//! Single-instance IPC over loopback TCP.
//!
//! The first GUI instance binds `127.0.0.1:0`, generates a random token and
//! writes `<state_dir>/instance.json` (`{"port": u16, "token": String}`). Later
//! invocations discover that file, authenticate with the token and hand a
//! single [`InstanceRequest`] to the running instance. A stale or unreadable
//! `instance.json` never blocks a new server: it is probed first and replaced
//! when nothing live answers.

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// File name inside the per-user state directory.
pub const INSTANCE_FILE: &str = "instance.json";

/// Maximum accepted request line (64 KiB).
const MAX_LINE_BYTES: usize = 64 * 1024;

const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(5);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);
const PROBE_TIMEOUT: Duration = Duration::from_millis(400);
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const DROP_JOIN_TIMEOUT: Duration = Duration::from_millis(500);

const OK_RESPONSE: &str = "{\"ok\":true}\n";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum InstanceRequest {
    Open { files: Vec<PathBuf> },
    ConvertTo { format: String, path: PathBuf },
    Activate,
}

#[derive(Serialize, Deserialize)]
struct InstanceFile {
    port: u16,
    token: String,
}

#[derive(Serialize)]
struct RequestLine<'a> {
    token: &'a str,
    request: &'a InstanceRequest,
}

#[derive(Serialize)]
struct ProbeLine<'a> {
    token: &'a str,
    probe: bool,
}

#[derive(Deserialize)]
struct RequestEnvelope {
    token: String,
    #[serde(default)]
    request: Option<InstanceRequest>,
    #[serde(default)]
    probe: bool,
}

/// Running single-instance server. Keeps the listener thread alive; dropping
/// it stops the listener and removes `instance.json` when it still belongs to
/// this server.
pub struct InstanceServer {
    shutdown: Arc<AtomicBool>,
    done: Option<Receiver<()>>,
    instance_path: PathBuf,
    token: String,
    port: u16,
}

impl InstanceServer {
    /// Ephemeral loopback port the server is listening on.
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for InstanceServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(done) = self.done.take() {
            // The listener is non-blocking and polls every few milliseconds,
            // so this normally returns immediately. A stuck connection must
            // never block shutdown, hence the bounded wait.
            let _ = done.recv_timeout(DROP_JOIN_TIMEOUT);
        }
        let _ = remove_instance_file_if_token(&self.instance_path, &self.token);
    }
}

/// Try to become the single running instance for `state_dir`.
///
/// Returns `Ok(None)` when an existing live instance answers its
/// `instance.json`; otherwise binds `127.0.0.1:0`, writes `instance.json` and
/// returns the server whose `Drop` cleans the file up again.
pub fn try_start_server(
    state_dir: &Path,
    handler: impl Fn(InstanceRequest) + Send + 'static,
) -> Result<Option<InstanceServer>, String> {
    fs::create_dir_all(state_dir).map_err(|err| {
        format!(
            "cannot create state directory {}: {err}",
            state_dir.display()
        )
    })?;
    let instance_path = state_dir.join(INSTANCE_FILE);

    if let Some(existing) = read_instance_file(&instance_path) {
        if probe_instance(&existing) {
            return Ok(None);
        }
        // Stale file (dead port, wrong token or foreign listener): replace it.
        let _ = fs::remove_file(&instance_path);
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .map_err(|err| format!("cannot bind instance listener: {err}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("cannot configure instance listener: {err}"))?;
    let port = listener
        .local_addr()
        .map_err(|err| format!("cannot read instance listener address: {err}"))?
        .port();
    let token = generate_token();
    write_instance_file(&instance_path, port, &token)?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let thread_shutdown = Arc::clone(&shutdown);
    let thread_token = token.clone();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let spawned = thread::Builder::new()
        .name("page2bit-instance".to_string())
        .spawn(move || {
            server_loop(listener, &thread_token, &handler, &thread_shutdown);
            let _ = done_tx.send(());
        });
    if let Err(err) = spawned {
        let _ = remove_instance_file_if_token(&instance_path, &token);
        return Err(format!("cannot start instance listener thread: {err}"));
    }

    Ok(Some(InstanceServer {
        shutdown,
        done: Some(done_rx),
        instance_path,
        token,
        port,
    }))
}

/// Send one request to the running instance described by
/// `<state_dir>/instance.json`. Returns `true` only when the server confirmed
/// with `{"ok":true}`; any error (missing file, refused connection, wrong
/// token, timeout, malformed response) yields `false`.
pub fn send_to_running(state_dir: &Path, request: &InstanceRequest) -> bool {
    let instance_path = state_dir.join(INSTANCE_FILE);
    let Some(instance) = read_instance_file(&instance_path) else {
        return false;
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, instance.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let line = RequestLine {
        token: &instance.token,
        request,
    };
    let Ok(mut payload) = serde_json::to_string(&line) else {
        return false;
    };
    payload.push('\n');
    if stream.write_all(payload.as_bytes()).is_err() {
        return false;
    }
    let _ = stream.flush();

    let mut reader = BufReader::new(stream).take((MAX_LINE_BYTES + 1) as u64);
    let mut response = String::new();
    if reader.read_line(&mut response).is_err() {
        return false;
    }
    response_ok(&response)
}

fn response_ok(response: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(response.trim())
        .ok()
        .and_then(|value| value.get("ok").and_then(|ok| ok.as_bool()))
        == Some(true)
}

fn probe_instance(instance: &InstanceFile) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, instance.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, PROBE_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROBE_TIMEOUT));
    let Ok(mut payload) = serde_json::to_string(&ProbeLine {
        token: &instance.token,
        probe: true,
    }) else {
        return false;
    };
    payload.push('\n');
    if stream.write_all(payload.as_bytes()).is_err() {
        return false;
    }
    let _ = stream.flush();
    let mut reader = BufReader::new(stream).take((MAX_LINE_BYTES + 1) as u64);
    let mut response = String::new();
    if reader.read_line(&mut response).is_err() {
        return false;
    }
    response_ok(&response)
}

fn server_loop(
    listener: TcpListener,
    token: &str,
    handler: &impl Fn(InstanceRequest),
    shutdown: &AtomicBool,
) {
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => handle_connection(stream, token, handler),
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(_) => thread::sleep(ACCEPT_POLL_INTERVAL),
        }
    }
}

fn handle_connection(stream: TcpStream, token: &str, handler: &impl Fn(InstanceRequest)) {
    // On Windows accepted sockets can inherit the listener's non-blocking mode;
    // force blocking mode with bounded timeouts so a stalled peer cannot pin
    // the server thread forever.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream).take((MAX_LINE_BYTES + 1) as u64);
    let mut line = Vec::new();
    if reader.read_until(b'\n', &mut line).is_err() {
        let _ = write_response(&stream, &error_response("malformed request"));
        return;
    }
    if line.len() > MAX_LINE_BYTES {
        let _ = write_response(&stream, &error_response("request too large"));
        return;
    }
    let text = String::from_utf8_lossy(&line);
    let text = text.trim_end_matches(&['\r', '\n'][..]);
    let envelope: RequestEnvelope = match serde_json::from_str(text) {
        Ok(envelope) => envelope,
        Err(_) => {
            let _ = write_response(&stream, &error_response("malformed request"));
            return;
        }
    };
    if envelope.token != token {
        let _ = write_response(&stream, &error_response("invalid token"));
        return;
    }
    if envelope.probe {
        let _ = write_response(&stream, OK_RESPONSE);
        return;
    }
    let Some(request) = envelope.request else {
        let _ = write_response(&stream, &error_response("missing request"));
        return;
    };
    handler(request);
    let _ = write_response(&stream, OK_RESPONSE);
}

fn write_response(mut stream: &TcpStream, body: &str) -> io::Result<()> {
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

fn error_response(message: &str) -> String {
    let encoded = serde_json::to_string(message).unwrap_or_else(|_| "\"error\"".to_string());
    format!("{{\"ok\":false,\"error\":{encoded}}}\n")
}

fn read_instance_file(path: &Path) -> Option<InstanceFile> {
    let bytes = fs::read(path).ok()?;
    let instance: InstanceFile = serde_json::from_slice(&bytes).ok()?;
    if instance.port == 0 || instance.token.trim().is_empty() {
        return None;
    }
    Some(instance)
}

fn write_instance_file(path: &Path, port: u16, token: &str) -> Result<(), String> {
    let file = InstanceFile {
        port,
        token: token.to_string(),
    };
    let json = serde_json::to_string(&file)
        .map_err(|err| format!("cannot serialize instance file: {err}"))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp_path = parent.join(format!(
        "{INSTANCE_FILE}.tmp-{}-{}",
        std::process::id(),
        generate_token()
    ));
    fs::write(&temp_path, json.as_bytes())
        .map_err(|err| format!("cannot write {}: {err}", temp_path.display()))?;
    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!("cannot write {}: {err}", path.display()));
    }
    Ok(())
}

fn remove_instance_file_if_token(path: &Path, token: &str) -> io::Result<()> {
    let Some(current) = read_instance_file(path) else {
        return Ok(());
    };
    if current.token == token {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    } else {
        Ok(())
    }
}

fn generate_token() -> String {
    let mut token = String::with_capacity(32);
    for _ in 0..2 {
        let state = RandomState::new();
        let mut hasher = state.build_hasher();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        let local = 0u8;
        hasher.write_usize(&local as *const u8 as usize);
        token.push_str(&format!("{:016x}", hasher.finish()));
    }
    token
}
