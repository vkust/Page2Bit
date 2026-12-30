//! System print dialog / print queue handoff for the current document PDF.
//!
//! This only *starts* printing: it never waits for the spooler to finish.
//! Windows uses `ShellExecuteW("print")`, which returns once the registered
//! print handler accepted the file (the spooler may still be reading it, so
//! callers should keep the temporary PDF alive until this call returns and
//! accept the platform's asynchronous handoff as documented in the plan).

use std::path::Path;

/// Send `path` to the platform's print mechanism.
///
/// Returns an error when `path` is not a regular file, when the platform
/// print command cannot be started, or when it exits unsuccessfully. The
/// error text includes the OS error details where available.
pub fn print_pdf(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err(format!(
            "file not found or not a regular file: {}",
            path.display()
        ));
    }
    platform::print_pdf(path)
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    type Hwnd = *mut core::ffi::c_void;
    type Hinstance = *mut core::ffi::c_void;
    type Lpcwstr = *const u16;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: Hwnd,
            lp_operation: Lpcwstr,
            lp_file: Lpcwstr,
            lp_parameters: Lpcwstr,
            lp_directory: Lpcwstr,
            n_show_cmd: i32,
        ) -> Hinstance;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
    }

    const SW_SHOWNORMAL: i32 = 1;

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn print_pdf(path: &Path) -> Result<(), String> {
        let operation = wide(OsStr::new("print"));
        let file = wide(path.as_os_str());
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = result as isize;
        if code > 32 {
            return Ok(());
        }
        let last_error = unsafe { GetLastError() };
        let os_code = if last_error != 0 {
            last_error
        } else if code >= 0 {
            code as u32
        } else {
            0
        };
        let os_message = if os_code != 0 {
            std::io::Error::from_raw_os_error(os_code as i32).to_string()
        } else {
            "unknown OS error".to_string()
        };
        Err(format!(
            "ShellExecuteW print failed for {}: code {code} ({os_message})",
            path.display()
        ))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::path::Path;
    use std::process::Command;

    pub fn print_pdf(path: &Path) -> Result<(), String> {
        let output = Command::new("lp")
            .arg(path)
            .output()
            .map_err(|err| format!("failed to run lp: {err}"))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        Err(format!(
            "lp failed for {} (status {}): {detail}",
            path.display(),
            output.status
        ))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::Path;
    use std::process::Command;

    pub fn print_pdf(path: &Path) -> Result<(), String> {
        let output = Command::new("open")
            .args(["-a", "Preview"])
            .arg(path)
            .output()
            .map_err(|err| format!("failed to run open -a Preview: {err}"))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        Err(format!(
            "open -a Preview failed for {} (status {}): {detail}",
            path.display(),
            output.status
        ))
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use std::path::Path;

    pub fn print_pdf(_path: &Path) -> Result<(), String> {
        Err("printing is not supported on this platform".to_string())
    }
}
