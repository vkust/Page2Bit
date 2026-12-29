#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Serialize;
use std::fs;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{Manager, RunEvent};

const DEFAULT_API_PORT: u16 = 8765;
const API_PORT_MAX: u16 = 8799;
static ACTIVE_API_PORT: AtomicU16 = AtomicU16::new(DEFAULT_API_PORT);

#[derive(Default)]
struct BackendInner {
    child: Option<Child>,
    error: Option<String>,
}

struct BackendProcess(Mutex<BackendInner>);

#[derive(Clone, Serialize)]
struct BackendStatus {
    ok: bool,
    port: u16,
    sidecar: Option<String>,
    error: Option<String>,
    log_path: Option<String>,
}

/// Saves a converted file via the native Windows save dialog.
/// The frontend sends base64 because Tauri IPC is JSON; files are local and modest in size.
#[tauri::command]
fn save_file(default_name: String, data_base64: String) -> Result<Option<String>, String> {
    let bytes = STANDARD
        .decode(data_base64.as_bytes())
        .map_err(|err| format!("invalid file payload: {err}"))?;
    let safe_name: String = default_name
        .chars()
        .map(|ch| {
            if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let file_name = if safe_name.trim().is_empty() {
        "converted".to_string()
    } else {
        safe_name
    };

    let Some(path) = rfd::FileDialog::new().set_file_name(&file_name).save_file() else {
        return Ok(None);
    };
    fs::write(&path, bytes).map_err(|err| format!("cannot write {}: {err}", path.display()))?;
    Ok(Some(path.to_string_lossy().to_string()))
}

#[cfg(windows)]
fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_window(_command: &mut Command) {}

fn api_reachable(port: u16) -> bool {
    let Ok(addr) = format!("127.0.0.1:{port}").parse::<SocketAddr>() else {
        return false;
    };
    TcpStream::connect_timeout(&addr, Duration::from_millis(220)).is_ok()
}

fn active_api_port() -> u16 {
    ACTIVE_API_PORT.load(Ordering::Relaxed)
}

fn api_is_pdftoall(port: u16) -> bool {
    let Ok(addr) = format!("127.0.0.1:{port}").parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(700)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    if stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut text = String::new();
    let mut buf = [0u8; 2048];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                text.push_str(&String::from_utf8_lossy(&buf[..n]));
                if text.len() > 4096 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let low = text.to_ascii_lowercase();
    low.contains("\"status\":\"ok\"") && low.contains("\"version\"")
}

fn port_free(port: u16) -> bool {
    let Ok(addr) = format!("127.0.0.1:{port}").parse::<SocketAddr>() else {
        return false;
    };
    match TcpListener::bind(addr) {
        Ok(listener) => {
            drop(listener);
            true
        }
        Err(_) => false,
    }
}

fn choose_backend_port(preferred: Option<u16>) -> Result<Option<u16>, String> {
    if let Some(port) = preferred {
        if api_is_pdftoall(port) {
            return Ok(None); // an existing PdfToAll API on the preferred port
        }
        if !api_reachable(port) && port_free(port) {
            return Ok(Some(port));
        }
    } else if api_is_pdftoall(DEFAULT_API_PORT) {
        log_line(&format!("existing PdfToAll API on {DEFAULT_API_PORT}; reusing it"));
        return Ok(None);
    }
    if api_reachable(DEFAULT_API_PORT) {
        log_line(&format!(
            "port {DEFAULT_API_PORT} is occupied by another process; looking for a free port"
        ));
    }
    for candidate in DEFAULT_API_PORT..=API_PORT_MAX {
        if !api_reachable(candidate) && port_free(candidate) {
            return Ok(Some(candidate));
        }
    }
    Err(format!(
        "no free local TCP port in {DEFAULT_API_PORT}..{API_PORT_MAX}"
    ))
}

fn find_sidecar() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let direct = dir.join("pdftoall-api.exe");
    if direct.is_file() {
        return Some(direct);
    }
    // Dev/frozen layouts may keep the target-triple suffix next to the binary.
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                if name.starts_with("pdftoall-api-") && name.ends_with(".exe") {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn log_root() -> Option<PathBuf> {
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(base).join("PdfToAll").join("logs"));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/PdfToAll/logs"))
}

fn log_line(message: &str) {
    let Some(dir) = log_root() else {
        return;
    };
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(dir.join("api.log")) {
        let _ = writeln!(file, "[{secs}] {message}");
    }
}

fn cleanup_legacy_ocr_dir() {
    let Some(base) = std::env::var_os("LOCALAPPDATA") else {
        return;
    };
    let dir = PathBuf::from(base).join("PdfToAll").join("engines");
    if dir.is_dir() {
        match fs::remove_dir_all(&dir) {
            Ok(()) => log_line(&format!("removed legacy OCR directory {}", dir.display())),
            Err(err) => log_line(&format!("cannot remove legacy OCR directory {}: {err}", dir.display())),
        }
    }
}

fn start_backend(preferred_port: Option<u16>) -> Result<(Option<Child>, u16), String> {
    let Some(port) = choose_backend_port(preferred_port)? else {
        ACTIVE_API_PORT.store(DEFAULT_API_PORT, Ordering::Relaxed);
        return Ok((None, DEFAULT_API_PORT));
    };
    ACTIVE_API_PORT.store(port, Ordering::Relaxed);
    if port != DEFAULT_API_PORT {
        log_line(&format!("using fallback local API port {port}"));
    }
    let port = port.to_string();
    let path = find_sidecar().ok_or_else(|| {
        let exe = std::env::current_exe()
            .map(|value| value.display().to_string())
            .unwrap_or_else(|_| "?".to_string());
        format!("pdftoall-api.exe not found next to {exe}")
    })?;
    let mut command = Command::new(&path);
    command
        .args(["serve", "--host", "127.0.0.1", "--port", &port])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Keep sidecar output in a log file so a failed first start can be diagnosed.
    if let Some(dir) = log_root() {
        let _ = fs::create_dir_all(&dir);
        if let Ok(file) = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(dir.join("api-server.log"))
        {
            if let Ok(stderr) = file.try_clone() {
                command.stdout(Stdio::from(file)).stderr(Stdio::from(stderr));
            }
        }
    }
    if !path.is_file() {
        return Err(format!("sidecar does not exist: {}", path.display()));
    }
    hide_window(&mut command);
    match command.spawn() {
        Ok(child) => {
            log_line(&format!(
                "started native sidecar pid={} port={} path={}",
                child.id(),
                port,
                path.display()
            ));
            Ok((Some(child), port.parse().unwrap_or(DEFAULT_API_PORT)))
        }
        Err(err) => {
            let message = format!("cannot start {}: {err}", path.display());
            log_line(&message);
            Err(message)
        }
    }
}

fn stop_backend(state: &BackendProcess) {
    if let Ok(mut guard) = state.0.lock() {
        if let Some(mut child) = guard.child.take() {
            // The bundled Rust sidecar is a single process, but older installs used a
            // PyInstaller bootloader + child; kill the whole tree so no child keeps the port.
            #[cfg(windows)]
            {
                let pid = child.id().to_string();
                let mut command = Command::new("taskkill");
                command
                    .args(["/PID", &pid, "/T", "/F"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                hide_window(&mut command);
                let _ = command.status();
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[tauri::command]
fn backend_status(state: tauri::State<BackendProcess>) -> BackendStatus {
    let mut stored_error = None;
    if let Ok(mut guard) = state.0.lock() {
        if let Some(child) = guard.child.as_mut() {
            if let Ok(Some(status)) = child.try_wait() {
                let message = format!("local API process exited: {status}");
                log_line(&message);
                guard.child = None;
                guard.error = Some(message);
            }
        }
        stored_error = guard.error.clone();
    }
    let port = active_api_port();
    let sidecar = find_sidecar().map(|path| path.to_string_lossy().to_string());
    let log_path = log_root().map(|path| path.join("api.log").to_string_lossy().to_string());
    BackendStatus {
        ok: api_reachable(port),
        port,
        sidecar,
        error: stored_error,
        log_path,
    }
}

#[tauri::command]
fn api_port() -> u16 {
    active_api_port()
}

fn preferred_backend_port() -> Option<u16> {
    std::env::var("PDFTOALL_API_PORT")
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
}

fn main() {
    log_line("starting PdfToAll desktop shell");
    let app = tauri::Builder::default()
        .setup(|app| {
            cleanup_legacy_ocr_dir();
            let (child, error) = match start_backend(preferred_backend_port()) {
                Ok((child, _port)) => (child, None),
                Err(err) => {
                    log_line(&format!("initial backend start failed: {err}"));
                    (None, Some(err))
                }
            };
            app.manage(BackendProcess(Mutex::new(BackendInner { child, error })));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            save_file,
            backend_status,
            api_port
        ])
        .build(tauri::generate_context!())
        .expect("error while building PdfToAll desktop shell");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = handle.try_state::<BackendProcess>() {
                stop_backend(&state);
            }
        }
    });
}
