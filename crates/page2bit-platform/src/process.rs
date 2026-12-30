//! Child-process runner with JSON progress lines and process-tree cancellation.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const POLL_INTERVAL: Duration = Duration::from_millis(25);
const STDERR_TAIL_LINES: usize = 20;
const STDOUT_TAIL_LINES: usize = 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChildProgress {
    pub fraction: f64,
    pub stage: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildOutput {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr_tail: String,
}

/// Run `program` with piped stdout/stderr.
///
/// Every stderr line that parses as `{"fraction": number, "stage": string}` is
/// forwarded to `progress` in arrival order. Other stderr lines are kept in
/// `stderr_tail` (last 20 lines). If `cancel` becomes true, the whole process
/// tree is killed and `Err("cancelled")` is returned. A non-zero exit returns an
/// error containing the exit status, the stdout tail and `stderr_tail`.
pub fn run_with_json_progress(
    program: &Path,
    args: &[OsString],
    progress: &mut dyn FnMut(ChildProgress),
    cancel: &AtomicBool,
) -> Result<ChildOutput, String> {
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".to_string());
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group so cancellation can kill descendants too.
        command.process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("failed to spawn {}: {err}", program.display()))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_reader = thread::spawn(move || -> Vec<u8> {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });

    let (sender, receiver) = mpsc::channel::<ChildProgress>();
    let stderr_reader = thread::spawn(move || -> VecDeque<String> {
        let mut tail: VecDeque<String> = VecDeque::new();
        if let Some(pipe) = stderr_pipe {
            let mut reader = BufReader::new(pipe);
            let mut raw = Vec::new();
            loop {
                raw.clear();
                match reader.read_until(b'\n', &mut raw) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let line = raw.strip_suffix(b"\n").unwrap_or(&raw);
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                let text = String::from_utf8_lossy(line).into_owned();
                if let Ok(event) = serde_json::from_str::<ChildProgress>(&text) {
                    let _ = sender.send(event);
                } else {
                    while tail.len() >= STDERR_TAIL_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(text);
                }
            }
        }
        tail
    });

    let mut cancelled = false;
    let mut wait_error = None;
    let exit_status = loop {
        drain_progress(&receiver, progress);
        if cancel.load(Ordering::SeqCst) {
            cancelled = true;
            kill_tree(&mut child);
            let _ = child.wait();
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(err) => {
                wait_error = Some(err.to_string());
                kill_tree(&mut child);
                let _ = child.wait();
                break None;
            }
        }
        thread::sleep(POLL_INTERVAL);
    };

    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr_lines: VecDeque<String> = stderr_reader.join().unwrap_or_default();
    let stderr_tail = stderr_lines.into_iter().collect::<Vec<_>>().join("\n");
    drain_progress(&receiver, progress);

    if cancelled {
        return Err("cancelled".to_string());
    }
    if let Some(err) = wait_error {
        return Err(format!("failed to wait for child process: {err}"));
    }
    let Some(status) = exit_status else {
        return Err("child process ended without an exit status".to_string());
    };
    let status_code = status.code().unwrap_or(-1);
    if !status.success() {
        let stdout_tail = tail_lines(&stdout, STDOUT_TAIL_LINES);
        return Err(format!(
            "process exited with status {status_code}; stdout: {stdout_tail}; stderr: {stderr_tail}"
        ));
    }
    Ok(ChildOutput {
        status: 0,
        stdout,
        stderr_tail,
    })
}

fn drain_progress(receiver: &Receiver<ChildProgress>, progress: &mut dyn FnMut(ChildProgress)) {
    for event in receiver.try_iter() {
        progress(event);
    }
}

fn tail_lines(bytes: &[u8], max_lines: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
fn kill_tree(child: &mut Child) {
    use std::os::windows::process::CommandExt;
    let pid = child.id().to_string();
    let mut taskkill = Command::new("taskkill");
    taskkill
        .args(["/PID", pid.as_str(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let _ = taskkill.status();
    let _ = child.kill();
}

#[cfg(unix)]
fn kill_tree(child: &mut Child) {
    // SAFETY: `kill` with a negative pid targets the child's process group,
    // created with `process_group(0)` above; pid comes from a live child handle.
    let _ = unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let _ = child.kill();
}

#[cfg(not(any(windows, unix)))]
fn kill_tree(child: &mut Child) {
    let _ = child.kill();
}
