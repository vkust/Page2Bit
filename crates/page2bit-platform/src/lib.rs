//! Page2Bit platform helpers: state directory and child-process protocol.

use std::env;
use std::path::PathBuf;

pub mod print;
pub mod process;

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
