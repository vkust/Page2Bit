//! Child-process runner tests: JSON progress ordering, failure details and
//! cancellation of the whole process tree.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use page2bit_platform::process::{run_with_json_progress, ChildOutput, ChildProgress};

#[cfg(windows)]
fn shell_args(script: &str) -> (PathBuf, Vec<OsString>) {
    (
        PathBuf::from("cmd"),
        vec![
            OsString::from("/V:ON"),
            OsString::from("/C"),
            OsString::from(script),
        ],
    )
}

#[cfg(unix)]
fn shell_args(script: &str) -> (PathBuf, Vec<OsString>) {
    (
        PathBuf::from("sh"),
        vec![OsString::from("-c"), OsString::from(script)],
    )
}

fn run_script(script: &str) -> (Result<ChildOutput, String>, Vec<ChildProgress>) {
    let (program, args) = shell_args(script);
    let cancel = AtomicBool::new(false);
    let mut events = Vec::new();
    let result = run_with_json_progress(&program, &args, &mut |event| events.push(event), &cancel);
    (result, events)
}

#[test]
fn progress_lines_are_delivered_in_order() {
    // Rust escapes embedded quotes for cmd.exe, so the Windows script passes
    // JSON through a variable and strips the backslashes with delayed expansion.
    #[cfg(windows)]
    let script = r#"set x={"fraction":0.25,"stage":"parse"} & echo !x:\=! 1>&2 & set y={"fraction":0.75,"stage":"render"} & echo !y:\=! 1>&2"#;
    #[cfg(unix)]
    let script =
        r#"printf '{"fraction":0.25,"stage":"parse"}\n{"fraction":0.75,"stage":"render"}\n' >&2"#;

    let (result, events) = run_script(script);
    let output = result.expect("progress command should succeed");
    assert_eq!(output.status, 0);
    assert_eq!(
        events,
        vec![
            ChildProgress {
                fraction: 0.25,
                stage: "parse".to_string(),
            },
            ChildProgress {
                fraction: 0.75,
                stage: "render".to_string(),
            },
        ]
    );
    assert!(output.stderr_tail.is_empty());
}

#[test]
fn non_zero_exit_reports_status_and_stderr() {
    #[cfg(windows)]
    let script = "echo boom 1>&2 & exit /b 3";
    #[cfg(unix)]
    let script = "echo boom >&2; exit 3";

    let (result, _) = run_script(script);
    let error = result.expect_err("non-zero exit must fail");
    assert!(error.contains("boom"), "error: {error}");
    assert!(error.contains('3'), "error: {error}");
}

#[test]
fn cancel_kills_process_tree_and_returns_promptly() {
    #[cfg(windows)]
    let script = "ping -n 30 127.0.0.1 >nul";
    #[cfg(unix)]
    let script = "sleep 30";

    let (program, args) = shell_args(script);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let trigger = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        flag.store(true, Ordering::SeqCst);
    });

    let started = Instant::now();
    let mut events = Vec::new();
    let result = run_with_json_progress(&program, &args, &mut |event| events.push(event), &cancel);
    let elapsed = started.elapsed();
    trigger.join().unwrap();

    assert_eq!(result, Err("cancelled".to_string()));
    assert!(events.is_empty());
    assert!(
        elapsed < Duration::from_secs(5),
        "cancellation took {elapsed:?}"
    );
}
