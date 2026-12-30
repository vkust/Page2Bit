//! Page2Bit platform helpers: state directory, child-process protocol,
//! single-instance IPC and Windows shell integration.

use std::env;
use std::path::{Path, PathBuf};

pub mod instance;
pub mod print;
pub mod process;
pub mod windows_shell;

/// Open the folder containing `path` in the platform file manager, selecting
/// the file where the platform supports it (Windows `explorer /select,`,
/// macOS `open -R`, Linux `xdg-open` on the parent directory).
pub fn open_in_folder(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("file not found: {}", path.display()));
    }
    open_platform::open_in_folder(path)
}

/// Open `path` with the platform's default handler (Windows `explorer`,
/// macOS `open`, Linux `xdg-open`).
pub fn open_path(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("file not found: {}", path.display()));
    }
    open_platform::open_path(path)
}

#[cfg(windows)]
mod open_platform {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    pub fn open_in_folder(path: &Path) -> Result<(), String> {
        // `raw_arg` keeps `/select,"<path>"` as one argument with only the
        // path quoted, so spaces in the path survive Explorer's parsing.
        Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to run explorer: {err}"))
    }

    pub fn open_path(path: &Path) -> Result<(), String> {
        Command::new("explorer")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to run explorer: {err}"))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod open_platform {
    use std::path::Path;
    use std::process::Command;

    pub fn open_in_folder(path: &Path) -> Result<(), String> {
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to run xdg-open: {err}"))
    }

    pub fn open_path(path: &Path) -> Result<(), String> {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to run xdg-open: {err}"))
    }
}

#[cfg(target_os = "macos")]
mod open_platform {
    use std::path::Path;
    use std::process::Command;

    pub fn open_in_folder(path: &Path) -> Result<(), String> {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to run open -R: {err}"))
    }

    pub fn open_path(path: &Path) -> Result<(), String> {
        Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| format!("failed to run open: {err}"))
    }
}

#[cfg(not(any(windows, unix)))]
mod open_platform {
    use std::path::Path;

    pub fn open_in_folder(_path: &Path) -> Result<(), String> {
        Err("opening folders is not supported on this platform".to_string())
    }

    pub fn open_path(_path: &Path) -> Result<(), String> {
        Err("opening files is not supported on this platform".to_string())
    }
}

/// Per-user Page2Bit state directory.
///
/// `PAGE2BIT_STATE_DIR` overrides the default when set to a non-empty value.
/// Windows uses `%LOCALAPPDATA%\Page2Bit` (falling back to the home profile's
/// `AppData\Local\Page2Bit`); other platforms use `~/.local/share/page2bit`.
pub fn state_dir() -> PathBuf {
    if let Some(value) = env::var_os("PAGE2BIT_STATE_DIR") {
        if !value.to_string_lossy().trim().is_empty() {
            return PathBuf::from(value);
        }
    }
    platform_default()
}

#[cfg(windows)]
fn platform_default() -> PathBuf {
    if let Some(local) = env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
        return PathBuf::from(local).join("Page2Bit");
    }
    let home = env::var_os("USERPROFILE")
        .filter(|value| !value.is_empty())
        .or_else(|| env::var_os("HOME").filter(|value| !value.is_empty()));
    match home {
        Some(home) => PathBuf::from(home)
            .join("AppData")
            .join("Local")
            .join("Page2Bit"),
        None => PathBuf::from("AppData").join("Local").join("Page2Bit"),
    }
}

#[cfg(not(windows))]
fn platform_default() -> PathBuf {
    match env::var_os("HOME").filter(|value| !value.is_empty()) {
        Some(home) => PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("page2bit"),
        None => PathBuf::from(".local").join("share").join("page2bit"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EnvRestore {
        key: &'static str,
        value: Option<std::ffi::OsString>,
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.value {
                Some(value) => env::set_var(self.key, value),
                None => env::remove_var(self.key),
            }
        }
    }

    #[test]
    fn state_dir_honors_override_and_falls_back_to_platform_default() {
        let _restore = EnvRestore {
            key: "PAGE2BIT_STATE_DIR",
            value: env::var_os("PAGE2BIT_STATE_DIR"),
        };

        let custom = env::temp_dir().join("page2bit-state-dir-test");
        env::set_var("PAGE2BIT_STATE_DIR", &custom);
        assert_eq!(state_dir(), custom);

        env::set_var("PAGE2BIT_STATE_DIR", "");
        let fallback = state_dir();
        assert_ne!(fallback, custom);
        #[cfg(windows)]
        assert_eq!(
            fallback.file_name().and_then(|name| name.to_str()),
            Some("Page2Bit")
        );
        #[cfg(not(windows))]
        assert_eq!(
            fallback.file_name().and_then(|name| name.to_str()),
            Some("page2bit")
        );
    }
}
