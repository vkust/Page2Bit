//! Windows Explorer context-menu integration.
//!
//! The registry plan is pure data available on every platform; installing,
//! removing and checking the entries writes per-user keys under
//! `HKCU\Software\Classes\SystemFileAssociations\.<ext>\shell\Page2Bit.*` on
//! Windows only.

use std::path::Path;

/// One HKCU registry value to create. `value_name == ""` is the default value
/// of the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryEntry {
    pub key: String,
    pub value_name: String,
    pub value: String,
}

/// File extensions that receive the Page2Bit context-menu verbs.
pub const CONTEXT_EXTENSIONS: [&str; 9] = [
    "pdf", "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif",
];

/// Conversion verbs: `(cli format name, display label)`.
pub const CONVERT_FORMATS: [(&str, &str); 4] = [
    ("docx", "DOCX"),
    ("xlsx", "XLSX"),
    ("pptx", "PPTX"),
    ("md", "MD"),
];

fn shell_root(ext: &str) -> String {
    format!("Software\\Classes\\SystemFileAssociations\\.{ext}\\shell")
}

#[cfg(windows)]
fn verb_names() -> Vec<String> {
    let mut verbs = Vec::with_capacity(1 + CONVERT_FORMATS.len());
    verbs.push("Page2Bit.Open".to_string());
    for (format, _) in CONVERT_FORMATS {
        verbs.push(format!("Page2Bit.Convert.{format}"));
    }
    verbs
}

/// Complete set of registry values for the Explorer context menu: for every
/// extension and verb a display name, an icon and a `\command` default value.
pub fn context_menu_plan(exe: &Path) -> Vec<RegistryEntry> {
    let exe_text = exe.to_string_lossy();
    let quoted = format!("\"{exe_text}\"");
    let icon = format!("{quoted},0");
    let open_command = format!("{quoted} \"%1\"");

    let verb_count = 1 + CONVERT_FORMATS.len();
    let mut entries = Vec::with_capacity(CONTEXT_EXTENSIONS.len() * verb_count * 3);
    for ext in CONTEXT_EXTENSIONS {
        let shell = shell_root(ext);
        let mut push_verb = |verb: &str, display: &str, command: &str| {
            let key = format!("{shell}\\{verb}");
            entries.push(RegistryEntry {
                key: key.clone(),
                value_name: String::new(),
                value: display.to_string(),
            });
            entries.push(RegistryEntry {
                key: key.clone(),
                value_name: "Icon".to_string(),
                value: icon.clone(),
            });
            entries.push(RegistryEntry {
                key: format!("{key}\\command"),
                value_name: String::new(),
                value: command.to_string(),
            });
        };
        push_verb("Page2Bit.Open", "Открыть в Page2Bit", &open_command);
        for (format, label) in CONVERT_FORMATS {
            let verb = format!("Page2Bit.Convert.{format}");
            let display = format!("Конвертировать в {label} (Page2Bit)");
            let command = format!("{quoted} --convert-to {format} \"%1\"");
            push_verb(&verb, &display, &command);
        }
    }
    entries
}

pub use platform::{context_menu_installed, install_context_menu, uninstall_context_menu};

#[cfg(windows)]
mod platform {
    use std::io;
    use std::path::Path;

    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    use super::{context_menu_plan, shell_root, verb_names, CONTEXT_EXTENSIONS};

    pub fn install_context_menu(exe: &Path) -> Result<(), String> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for entry in context_menu_plan(exe) {
            let (key, _) = hkcu
                .create_subkey(&entry.key)
                .map_err(|err| format!("cannot create HKCU\\{}: {err}", entry.key))?;
            key.set_value(entry.value_name.as_str(), &entry.value)
                .map_err(|err| {
                    format!(
                        "cannot set HKCU\\{} [{}]: {err}",
                        entry.key, entry.value_name
                    )
                })?;
        }
        Ok(())
    }

    pub fn uninstall_context_menu() -> Result<(), String> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for ext in CONTEXT_EXTENSIONS {
            for verb in verb_names() {
                let path = format!("{}\\{verb}", shell_root(ext));
                match hkcu.delete_subkey_all(&path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => return Err(format!("cannot delete HKCU\\{path}: {err}")),
                }
            }
        }
        Ok(())
    }

    pub fn context_menu_installed() -> Result<bool, String> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for ext in CONTEXT_EXTENSIONS {
            for verb in verb_names() {
                let path = format!("{}\\{verb}\\command", shell_root(ext));
                let key = match hkcu.open_subkey_with_flags(&path, KEY_READ) {
                    Ok(key) => key,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
                    Err(err) => return Err(format!("cannot read HKCU\\{path}: {err}")),
                };
                match key.get_value::<String, _>("") {
                    Ok(value) if !value.trim().is_empty() => {}
                    Ok(_) => return Ok(false),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
                    Err(err) => return Err(format!("cannot read HKCU\\{path}: {err}")),
                }
            }
        }
        Ok(true)
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    const ERROR: &str = "context menu is supported on Windows only";

    pub fn install_context_menu(_exe: &Path) -> Result<(), String> {
        Err(ERROR.to_string())
    }

    pub fn uninstall_context_menu() -> Result<(), String> {
        Err(ERROR.to_string())
    }

    pub fn context_menu_installed() -> Result<bool, String> {
        Err(ERROR.to_string())
    }
}
