//! One-time migration of the legacy PdfToAll UniDoc pack.
//!
//! Older PdfToAll builds keep the UniDoc engine pack in
//! `%LOCALAPPDATA%\PdfToAll\unidoc`. Page2Bit stores its pack in
//! `%LOCALAPPDATA%\Page2Bit\unidoc`; on first GUI start we copy a complete
//! legacy pack into the new location so existing users do not have to
//! download it again. The legacy directory is never modified or removed.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process;

use crate::error::{PdftoallError, Result};
use crate::unidoc_pack::{
    default_unidoc_pack_dir, dir_env_override, unidoc_pack_dir, ENGINE_FILE, MANIFEST_FILE,
    VERSION_FILE,
};

const LEGACY_PACK_VENDOR_DIR: &str = "PdfToAll";
const PACK_DIR_NAME: &str = "unidoc";

fn local_appdata_base() -> Option<PathBuf> {
    if let Ok(local) = env::var("LOCALAPPDATA") {
        let trimmed = local.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = env::var("USERPROFILE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            env::var("HOME")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })?;
    Some(PathBuf::from(home).join("AppData").join("Local"))
}

/// Pure helper: look for `PdfToAll\unidoc` inside an explicit local-appdata
/// base directory. Returns `Some` only when the directory exists.
pub fn legacy_unidoc_dir_in(local_appdata: &Path) -> Option<PathBuf> {
    let candidate = local_appdata
        .join(LEGACY_PACK_VENDOR_DIR)
        .join(PACK_DIR_NAME);
    candidate.is_dir().then_some(candidate)
}

/// Legacy UniDoc pack directory (`%LOCALAPPDATA%\PdfToAll\unidoc`) when it
/// exists. Always `None` on non-Windows platforms.
pub fn legacy_unidoc_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    legacy_unidoc_dir_in(&local_appdata_base()?)
}

fn pack_is_complete(root: &Path) -> bool {
    root.join(ENGINE_FILE).is_file()
        && root.join(MANIFEST_FILE).is_file()
        && root.join(VERSION_FILE).is_file()
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        }
        // Symlinks and other special entries are ignored: the official pack
        // never contains them and we do not want to follow them out of tree.
    }
    Ok(())
}

fn temp_migration_dir(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_os_string();
    name.push(format!(".tmp-migrate-{}", process::id()));
    PathBuf::from(name)
}

fn cleanup_temp(temp: &Path) {
    if temp.is_dir() {
        let _ = fs::remove_dir_all(temp);
    } else if temp.exists() {
        let _ = fs::remove_file(temp);
    }
}

/// Copy a complete legacy pack at `legacy` into `dest`.
///
/// Returns `Ok(false)` when `dest` already exists (it is never overwritten),
/// when `legacy` does not exist, or when `legacy` is not a complete pack
/// (missing `unidoc-engine.exe`, `models/manifest.json` or `VERSION`).
/// Otherwise the tree is copied into `<dest>.tmp-migrate-<pid>` and renamed
/// into place; the temporary directory is removed on any failure.
pub fn migrate_unidoc_from(legacy: &Path, dest: &Path) -> Result<bool> {
    if dest.exists() || fs::symlink_metadata(dest).is_ok() {
        return Ok(false);
    }
    if !legacy.is_dir() || !pack_is_complete(legacy) {
        return Ok(false);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| {
            PdftoallError::io(format!(
                "failed to create UniDoc migration directory {}: {err}",
                parent.display()
            ))
        })?;
    }
    let temp = temp_migration_dir(dest);
    if temp.exists() || fs::symlink_metadata(&temp).is_ok() {
        cleanup_temp(&temp);
    }
    if let Err(err) = copy_tree(legacy, &temp) {
        cleanup_temp(&temp);
        return Err(PdftoallError::io(format!(
            "failed to migrate UniDoc pack from {} to {}: {err}",
            legacy.display(),
            dest.display()
        )));
    }
    if let Err(err) = fs::rename(&temp, dest) {
        cleanup_temp(&temp);
        // Another process (e.g. a concurrent CLI invocation) may have
        // installed the destination between our check and the rename.
        if dest.exists() || fs::symlink_metadata(dest).is_ok() {
            return Ok(false);
        }
        return Err(PdftoallError::io(format!(
            "failed to finish UniDoc pack migration to {}: {err}",
            dest.display()
        )));
    }
    Ok(true)
}

/// Migrate the legacy PdfToAll pack into the default Page2Bit pack directory.
pub fn migrate_legacy_unidoc(dest: &Path) -> Result<bool> {
    match legacy_unidoc_dir() {
        Some(legacy) => migrate_unidoc_from(&legacy, dest),
        None => Ok(false),
    }
}

/// Startup entry point called by the viewer before the app reads the UniDoc
/// status. Does nothing when either `PAGE2BIT_UNIDOC_DIR` or
/// `PDFTOALL_UNIDOC_DIR` is set, or when `unidoc_pack_dir()` is not the
/// default Page2Bit directory.
pub fn maybe_migrate_on_startup() -> Result<bool> {
    if dir_env_override().is_some() {
        return Ok(false);
    }
    let dest = unidoc_pack_dir();
    if dest != default_unidoc_pack_dir() {
        return Ok(false);
    }
    migrate_legacy_unidoc(&dest)
}
