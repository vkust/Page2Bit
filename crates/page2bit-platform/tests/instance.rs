//! Single-instance IPC tests: token-authenticated loopback TCP server,
//! stale `instance.json` recovery and request delivery.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use page2bit_platform::instance::{send_to_running, try_start_server, InstanceRequest};

fn read_instance(dir: &Path) -> (u16, String) {
    let text = std::fs::read_to_string(dir.join("instance.json")).expect("instance.json");
    let value: serde_json::Value = serde_json::from_str(&text).expect("valid instance.json");
    let port = value["port"].as_u64().expect("port") as u16;
    let token = value["token"].as_str().expect("token").to_string();
    (port, token)
}

fn send_raw(port: u16, line: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream.write_all(line.as_bytes()).unwrap();
    stream.write_all(b"\n").unwrap();
    stream.flush().unwrap();
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response).unwrap();
    response
}

#[test]
fn server_starts_once_delivers_requests_and_removes_file_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    let server = try_start_server(dir.path(), move |request| {
        let _ = tx.send(request);
    })
    .expect("start server")
    .expect("first instance must become the server");
    assert!(dir.path().join("instance.json").is_file());
    let (port, token) = read_instance(dir.path());
    assert_ne!(port, 0);
    assert!(!token.is_empty());

    // A second attempt sees the live instance and does not start a server.
    let (tx2, _rx2) = mpsc::channel();
    let second = try_start_server(dir.path(), move |request| {
        let _ = tx2.send(request);
    })
    .expect("probe existing instance");
    assert!(
        second.is_none(),
        "second server must observe the running one"
    );

    // Open request is delivered to the handler.
    let files = vec![
        PathBuf::from(r"C:\docs\a.pdf"),
        PathBuf::from(r"C:\docs\b.png"),
    ];
    assert!(send_to_running(
        dir.path(),
        &InstanceRequest::Open {
            files: files.clone()
        }
    ));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        InstanceRequest::Open { files }
    );

    // ConvertTo request is delivered.
    let convert = InstanceRequest::ConvertTo {
        format: "md".to_string(),
        path: PathBuf::from(r"C:\docs\plan.pdf"),
    };
    assert!(send_to_running(dir.path(), &convert));
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), convert);

    // Sequential requests are all handled.
    assert!(send_to_running(dir.path(), &InstanceRequest::Activate));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        InstanceRequest::Activate
    );
    assert!(send_to_running(dir.path(), &convert));
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), convert);

    drop(server);
    assert!(
        !dir.path().join("instance.json").exists(),
        "Drop must remove instance.json"
    );
    assert!(!send_to_running(dir.path(), &InstanceRequest::Activate));

    // After the server is gone a new instance can take over.
    let (tx3, rx3) = mpsc::channel();
    let restarted = try_start_server(dir.path(), move |request| {
        let _ = tx3.send(request);
    })
    .expect("restart server");
    assert!(restarted.is_some());
    assert!(send_to_running(dir.path(), &InstanceRequest::Activate));
    assert_eq!(
        rx3.recv_timeout(Duration::from_secs(3)).unwrap(),
        InstanceRequest::Activate
    );
}

#[test]
fn stale_or_unreadable_instance_file_does_not_block_new_server() {
    let dir = tempfile::tempdir().unwrap();

    // Unused port recorded in a stale instance.json.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    std::fs::write(
        dir.path().join("instance.json"),
        format!("{{\"port\":{port},\"token\":\"stale-token\"}}"),
    )
    .unwrap();

    let (tx, rx) = mpsc::channel();
    let server = try_start_server(dir.path(), move |request| {
        let _ = tx.send(request);
    })
    .expect("stale instance must not block")
    .expect("new server");
    let (_new_port, new_token) = read_instance(dir.path());
    assert_ne!(new_token, "stale-token");
    assert!(send_to_running(dir.path(), &InstanceRequest::Activate));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        InstanceRequest::Activate
    );
    drop(server);
    assert!(!dir.path().join("instance.json").exists());

    // Garbage instance.json is treated as stale as well.
    std::fs::write(dir.path().join("instance.json"), "not json at all").unwrap();
    let server = try_start_server(dir.path(), |_request| {})
        .expect("garbage instance must not block")
        .expect("new server");
    let (_port, token) = read_instance(dir.path());
    assert!(!token.is_empty());
    drop(server);
    assert!(!dir.path().join("instance.json").exists());

    // Missing state dir is created on demand.
    let nested = dir.path().join("nested").join("state");
    let server = try_start_server(&nested, |_request| {})
        .expect("create state dir")
        .expect("server");
    assert!(nested.join("instance.json").is_file());
    drop(server);
    assert!(!nested.join("instance.json").exists());
}

#[test]
fn wrong_token_and_malformed_lines_are_rejected_without_calling_handler() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    let server = try_start_server(dir.path(), move |request| {
        let _ = tx.send(request);
    })
    .expect("start server")
    .expect("server");
    let (port, token) = read_instance(dir.path());

    // Wrong token: ok:false with error, handler not called.
    let response = send_raw(port, r#"{"token":"wrong","request":"Activate"}"#);
    assert!(response.starts_with(r#"{"ok":false"#), "{response:?}");
    assert!(response.contains("invalid token"), "{response:?}");
    assert!(
        rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "handler must not run for a wrong token"
    );

    // Malformed JSON: ok:false, no panic, handler not called.
    let response = send_raw(port, "definitely not json");
    assert!(response.starts_with(r#"{"ok":false"#), "{response:?}");
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());

    // Valid token still works after bad connections.
    let response = send_raw(
        port,
        &format!(r#"{{"token":"{token}","request":"Activate"}}"#),
    );
    assert_eq!(response.trim(), r#"{"ok":true}"#);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        InstanceRequest::Activate
    );
    drop(server);
}

#[test]
fn send_to_running_returns_false_without_instance_file() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!send_to_running(dir.path(), &InstanceRequest::Activate));
    assert!(!send_to_running(
        &dir.path().join("missing"),
        &InstanceRequest::Open { files: vec![] }
    ));
}
