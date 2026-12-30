//! Opt-in startup timing trace (`PAGE2BIT_TRACE=1`).
//!
//! Prints `page2bit-trace: <event> <unix_ms>` lines to stderr for acceptance
//! measurements: `start` (process start), `window` (after the first frame),
//! `first_page` (when the first page texture is uploaded). When the variable
//! is not set to `1`, every helper is a cheap no-op and nothing is printed.

use std::env;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static WINDOW_LOGGED: AtomicBool = AtomicBool::new(false);
static FIRST_PAGE_LOGGED: AtomicBool = AtomicBool::new(false);

/// True only when `PAGE2BIT_TRACE=1` is set in the process environment.
pub fn enabled() -> bool {
    env::var("PAGE2BIT_TRACE")
        .map(|value| value.trim() == "1")
        .unwrap_or(false)
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

fn emit(event: &str) {
    if !enabled() {
        return;
    }
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "page2bit-trace: {event} {}", now_ms());
    let _ = stderr.flush();
}

/// Emit the `start` timestamp (process start, called from `main`).
pub fn trace_start() {
    emit("start");
}

/// Emit the `window` timestamp once, after the first frame was built.
pub fn trace_window_once() {
    if enabled() && !WINDOW_LOGGED.swap(true, Ordering::SeqCst) {
        emit("window");
    }
}

/// Emit the `first_page` timestamp once, when the first page texture is
/// uploaded.
pub fn trace_first_page_once() {
    if enabled() && !FIRST_PAGE_LOGGED.swap(true, Ordering::SeqCst) {
        emit("first_page");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EnvRestore {
        value: Option<String>,
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.value {
                Some(value) => env::set_var("PAGE2BIT_TRACE", value),
                None => env::remove_var("PAGE2BIT_TRACE"),
            }
        }
    }

    #[test]
    fn enabled_follows_page2bit_trace_env() {
        let _restore = EnvRestore {
            value: env::var("PAGE2BIT_TRACE").ok(),
        };
        env::remove_var("PAGE2BIT_TRACE");
        assert!(!enabled());
        env::set_var("PAGE2BIT_TRACE", "0");
        assert!(!enabled());
        env::set_var("PAGE2BIT_TRACE", "1");
        assert!(enabled());
    }
}
