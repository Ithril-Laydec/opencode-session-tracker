use std::{
    fs,
    io::{Read, Write},
    net::Shutdown,
    os::unix::fs::PermissionsExt,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use session_reconciler::{
    ipc::{IpcConfig, IpcServer, PublisherGate, SocketPath},
    rpc::ReplyEnvelope,
};

static NEXT_TEMP_SOCKET: AtomicUsize = AtomicUsize::new(0);

struct TempSocket {
    runtime_dir: PathBuf,
}

impl TempSocket {
    fn new() -> Self {
        let unique = NEXT_TEMP_SOCKET.fetch_add(1, Ordering::Relaxed);
        let runtime_dir = std::env::temp_dir().join(format!(
            "session-reconciler-ipc-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&runtime_dir).unwrap();
        Self { runtime_dir }
    }

    fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }
}

impl Drop for TempSocket {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.runtime_dir).unwrap();
    }
}

fn transact(socket_path: &Path, message: &str) -> ReplyEnvelope {
    let mut stream = UnixStream::connect(socket_path).unwrap();
    stream.write_all(message.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    serde_json::from_str(&reply).unwrap()
}

fn publisher(kind: &str, sequence: u64, payload: &str) -> String {
    format!(
        r#"{{"v":1,"kind":"{kind}","request_id":"550e8400-e29b-41d4-a716-446655440000","publisher":{{"id":"550e8400-e29b-41d4-a716-446655440001","generation":"550e8400-e29b-41d4-a716-446655440002","seq":{sequence}}},"opencode":{{"boot_id":"550e8400-e29b-41d4-a716-446655440003","pid":10,"starttime_ticks":100}},"kitty":{{"boot_id":"550e8400-e29b-41d4-a716-446655440004","pid":20,"starttime_ticks":200}},"session_id":"ses-1","profile":"personal","cwd":"/project","payload":{payload}}}"#
    ) + "\n"
}

fn hello(sequence: u64) -> String {
    publisher("hello", sequence, "{}")
}

fn inventory(sequence: u64, payload: &str) -> String {
    publisher("inventory", sequence, payload)
}

#[test]
fn publisher_socket_accepts_hello_and_deduplicates_its_sequence() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        server.serve_publisher(&mut publishers).unwrap();
        server.serve_publisher(&mut publishers).unwrap();
    });

    let accepted = transact(socket_path.as_path(), &hello(1));
    let duplicate = transact(socket_path.as_path(), &hello(1));
    server_thread.join().unwrap();

    assert!(accepted.ok);
    assert_eq!(accepted.data, serde_json::json!({"deduplicated": false}));
    assert!(duplicate.ok);
    assert_eq!(duplicate.data, serde_json::json!({"deduplicated": true}));
}

#[test]
fn publisher_socket_rejects_inventory_without_the_complete_semantic_dto() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        server.serve_publisher(&mut publishers).unwrap();
        server.serve_publisher(&mut publishers).unwrap();
    });

    let accepted = transact(socket_path.as_path(), &hello(1));
    let rejected = transact(socket_path.as_path(), &inventory(2, r#"{"sessions":[]}"#));
    server_thread.join().unwrap();

    assert!(accepted.ok);
    assert!(!rejected.ok);
    assert_eq!(rejected.request_id, "550e8400-e29b-41d4-a716-446655440000");
    assert_eq!(rejected.error.unwrap().code, "INVALID_MESSAGE");
}

#[test]
fn publisher_socket_rejects_a_json_object_without_its_required_ndjson_newline() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        server
            .serve_publisher(&mut PublisherGate::default())
            .unwrap();
    });

    let rejected = transact(socket_path.as_path(), hello(1).trim_end());
    server_thread.join().unwrap();

    assert!(!rejected.ok);
    assert_eq!(rejected.error.unwrap().code, "INVALID_MESSAGE");
}

#[test]
fn publisher_socket_uses_configured_deadlines_permissions_and_line_limit() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let max_line_bytes = config.max_line_bytes;
    assert_eq!(config.publisher_deadlines.connect.as_millis(), 100);
    assert_eq!(config.publisher_deadlines.write.as_millis(), 100);
    assert_eq!(config.publisher_deadlines.read.as_millis(), 150);
    let server = IpcServer::bind(config).unwrap();
    assert_eq!(
        fs::metadata(temp_socket.runtime_dir())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(socket_path.as_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let server_thread = thread::spawn(move || {
        server
            .serve_publisher(&mut PublisherGate::default())
            .unwrap();
    });

    let rejected = transact(socket_path.as_path(), &"x".repeat(max_line_bytes + 1));
    server_thread.join().unwrap();

    assert!(!rejected.ok);
    assert_eq!(rejected.error.unwrap().code, "MESSAGE_TOO_LARGE");
}

#[test]
fn publisher_socket_accepts_every_valid_publisher_dto() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        for _ in 0..4 {
            server.serve_publisher(&mut publishers).unwrap();
        }
    });

    let replies = [
        transact(socket_path.as_path(), &hello(1)),
        transact(
            socket_path.as_path(),
            &inventory(
                2,
                r#"{"sessions":[{"id":"ses-1","parent_id":null,"status":"idle","title":"title","project":"/project","cwd":"/project","branch":"main","cost":1.25}],"pending_permissions":[],"pending_questions":[]}"#,
            ),
        ),
        transact(
            socket_path.as_path(),
            &publisher(
                "event",
                3,
                r#"{"name":"session.status","session_id":"ses-1"}"#,
            ),
        ),
        transact(
            socket_path.as_path(),
            &publisher("goodbye", 4, r#"{"disable_restore":true}"#),
        ),
    ];
    server_thread.join().unwrap();

    assert!(replies.iter().all(|reply| reply.ok));
}
