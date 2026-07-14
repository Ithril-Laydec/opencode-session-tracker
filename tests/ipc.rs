use std::{
    fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::Duration,
};

use session_reconciler::{
    ipc::{
        is_recoverable_reply_error, Deadlines, EventPayload, IpcClient, IpcConfig, IpcServer,
        PublisherGate, SocketConnector, SocketPath, MAX_LINE_BYTES,
    },
    rpc::ReplyEnvelope,
};

static NEXT_TEMP_SOCKET: AtomicUsize = AtomicUsize::new(0);

struct TempSocket {
    runtime_dir: PathBuf,
}

#[test]
fn event_payload_shape_deserializes_raw_names_and_payload() {
    for name in [
        "session.created",
        "session.updated",
        "session.deleted",
        "session.status",
        "session.idle",
        "permission.asked",
        "permission.replied",
        "permission.v2.asked",
        "permission.v2.replied",
        "question.asked",
        "question.replied",
        "question.rejected",
        "question.v2.asked",
        "question.v2.replied",
        "question.v2.rejected",
    ] {
        let payload = serde_json::json!({
            "name": name,
            "session_id": "ses-raw",
            "payload": {"requestID": "req-1", "answer": {"choice": "no"}},
        });
        let decoded: EventPayload = serde_json::from_value(payload).unwrap();
        assert_eq!(decoded.name, name);
        assert_eq!(decoded.payload["requestID"], "req-1");
    }
}

fn event_payload(name: &str, sequence: u64) -> String {
    format!(
        r#"{{"name":"{name}","session_id":"ses-1","payload":{{"requestID":"req-{sequence}","nested":{{"answer":["no",1,true]}}}}}}"#
    )
}

#[test]
fn publisher_socket_validates_and_hands_off_all_relevant_events_with_raw_payload() {
    let names = [
        "session.created",
        "session.updated",
        "session.deleted",
        "session.status",
        "session.idle",
        "permission.asked",
        "permission.replied",
        "permission.v2.asked",
        "permission.v2.replied",
        "question.asked",
        "question.replied",
        "question.rejected",
        "question.v2.asked",
        "question.v2.replied",
        "question.v2.rejected",
    ];
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let count = names.len();
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        let mut accepted = Vec::new();
        for _ in 0..=count {
            server
                .serve_publisher_with(&mut publishers, |message| {
                    accepted.push(message.clone());
                    ReplyEnvelope::accepted(message.request_id, serde_json::json!({}))
                })
                .unwrap();
        }
        accepted
    });

    assert!(transact(socket_path.as_path(), &hello(1)).ok);
    for (sequence, name) in names.iter().enumerate() {
        assert!(
            transact(
                socket_path.as_path(),
                &publisher(
                    "event",
                    sequence as u64 + 2,
                    &event_payload(name, sequence as u64)
                )
            )
            .ok
        );
    }
    let accepted = server_thread.join().unwrap();

    assert_eq!(accepted.len(), names.len() + 1);
    for (message, name) in accepted.iter().skip(1).zip(names) {
        assert_eq!(message.payload["name"], name);
        assert_eq!(
            message.payload["payload"]["nested"]["answer"],
            serde_json::json!(["no", 1, true])
        );
    }
}

fn assert_invalid_publisher(message: String, expected_message: &str) {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        server.serve_publisher(&mut publishers).unwrap();
        server.serve_publisher(&mut publishers).unwrap();
    });
    assert!(transact(socket_path.as_path(), &hello(1)).ok);
    let rejected = transact(socket_path.as_path(), &message);
    server_thread.join().unwrap();
    assert!(!rejected.ok);
    let error = rejected.error.unwrap();
    assert_eq!(error.code, "INVALID_MESSAGE");
    assert_eq!(error.message, expected_message);
}

#[test]
fn publisher_socket_rejects_unknown_event_names_at_the_validation_boundary() {
    assert_invalid_publisher(
        publisher("event", 2, &event_payload("session.unknown", 1)),
        "invalid relevant event",
    );
}

#[test]
fn publisher_socket_rejects_zero_sequence_at_the_validation_boundary() {
    assert_invalid_publisher(
        publisher("event", 0, &event_payload("session.status", 1)),
        "publisher identity and session fields are required",
    );
}

#[test]
fn publisher_socket_rejects_malformed_process_identity_at_the_validation_boundary() {
    assert_invalid_publisher(
        publisher("event", 2, &event_payload("session.status", 1))
            .replace("\"pid\":10", "\"pid\":0"),
        "invalid process incarnation",
    );
}

#[derive(Clone)]
struct DelayedConnector {
    delay: Duration,
}

impl SocketConnector for DelayedConnector {
    fn connect(&self, socket_path: &Path) -> io::Result<UnixStream> {
        let stream = UnixStream::connect(socket_path)?;
        thread::sleep(self.delay);
        Ok(stream)
    }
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

fn hello_with_cwd(cwd: &str) -> String {
    format!(
        "{}\n",
        serde_json::json!({
            "v": 1,
            "kind": "hello",
            "request_id": "550e8400-e29b-41d4-a716-446655440000",
            "publisher": {"id": "550e8400-e29b-41d4-a716-446655440001", "generation": "550e8400-e29b-41d4-a716-446655440002", "seq": 1},
            "opencode": {"boot_id": "550e8400-e29b-41d4-a716-446655440003", "pid": 10, "starttime_ticks": 100},
            "kitty": {"boot_id": "550e8400-e29b-41d4-a716-446655440004", "pid": 20, "starttime_ticks": 200},
            "session_id": "ses-1",
            "profile": "personal",
            "cwd": cwd,
            "payload": {},
        })
    )
}

fn hello_with_total_bytes(total: usize) -> String {
    let empty = hello_with_cwd("");
    hello_with_cwd(&"x".repeat(total - empty.len()))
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
fn publisher_socket_rejects_inventory_and_accepts_only_raw_event_publishers() {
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
                r#"{"name":"session.status","session_id":"ses-1","payload":{"status":"idle"}}"#,
            ),
        ),
        transact(
            socket_path.as_path(),
            &publisher("goodbye", 4, r#"{"disable_restore":true}"#),
        ),
    ];
    server_thread.join().unwrap();

    assert!(replies[0].ok);
    assert!(!replies[1].ok);
    assert!(replies[2].ok);
    assert!(replies[3].ok);
}

#[test]
fn publisher_socket_accepts_an_event_after_an_inventory_rejection() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        for _ in 0..3 {
            server.serve_publisher(&mut publishers).unwrap();
        }
    });

    assert!(transact(socket_path.as_path(), &hello(1)).ok);
    assert!(!transact(socket_path.as_path(), &inventory(3, r#"{"sessions":[{"id":"ses-1","parent_id":null,"status":"idle"}],"pending_permissions":[],"pending_questions":[]}"#)).ok);
    let stale = transact(
        socket_path.as_path(),
        &publisher(
            "event",
            2,
            r#"{"name":"session.status","session_id":"ses-1","payload":{"status":"idle"}}"#,
        ),
    );
    server_thread.join().unwrap();

    assert!(stale.ok);
}

#[test]
fn ipc_client_enforces_a_real_read_deadline_when_the_peer_never_replies() {
    let temp_socket = TempSocket::new();
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let listener = UnixListener::bind(socket_path.as_path()).unwrap();
    let server_thread = thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_millis(50));
    });
    let mut config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    config.publisher_deadlines = Deadlines {
        connect: Duration::from_millis(10),
        write: Duration::from_millis(10),
        read: Duration::from_millis(10),
    };
    let client = IpcClient::new(config);
    let mut stream = client.connect().unwrap();

    let error = client.read_reply(&mut stream).unwrap_err();
    server_thread.join().unwrap();

    assert!(matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ));
}

#[test]
fn ipc_client_enforces_a_real_write_deadline_when_the_peer_never_reads() {
    let temp_socket = TempSocket::new();
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let listener = UnixListener::bind(socket_path.as_path()).unwrap();
    let server_thread = thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_millis(50));
    });
    let mut config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    config.publisher_deadlines = Deadlines {
        connect: Duration::from_millis(10),
        write: Duration::from_millis(10),
        read: Duration::from_millis(10),
    };
    let client = IpcClient::new(config);
    let mut stream = client.connect().unwrap();

    let error = client
        .write_line(&mut stream, &vec![b'x'; 8 * 1024 * 1024])
        .unwrap_err();
    server_thread.join().unwrap();

    assert!(matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ));
}

#[test]
fn ipc_client_enforces_a_real_connect_deadline_for_a_slow_unix_connector() {
    let temp_socket = TempSocket::new();
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let _listener = UnixListener::bind(socket_path.as_path()).unwrap();
    let mut config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    config.publisher_deadlines = Deadlines {
        connect: Duration::from_millis(10),
        write: Duration::from_millis(10),
        read: Duration::from_millis(10),
    };
    let client = IpcClient::with_connector(
        config,
        DelayedConnector {
            delay: Duration::from_millis(50),
        },
    );

    let error = client.connect().unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
}

#[test]
fn publisher_socket_accepts_exact_limit_and_rejects_the_next_byte() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let exact = hello_with_total_bytes(MAX_LINE_BYTES);
    let oversized = hello_with_total_bytes(MAX_LINE_BYTES + 1);
    assert_eq!(exact.len(), MAX_LINE_BYTES);
    assert_eq!(oversized.len(), MAX_LINE_BYTES + 1);
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        server.serve_publisher(&mut publishers).unwrap();
        server.serve_publisher(&mut publishers).unwrap();
    });

    let accepted = transact(socket_path.as_path(), &exact);
    let rejected = transact(socket_path.as_path(), &oversized);
    server_thread.join().unwrap();

    assert!(accepted.ok);
    assert!(!rejected.ok);
    assert_eq!(rejected.error.unwrap().code, "MESSAGE_TOO_LARGE");
}

#[test]
fn publisher_socket_forwards_an_accepted_message_to_the_actor_handoff() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        server
            .serve_publisher_with(&mut publishers, |message| {
                assert_eq!(message.kind, session_reconciler::ipc::PublisherKind::Hello);
                ReplyEnvelope::accepted(message.request_id, serde_json::json!({"queued": true}))
            })
            .unwrap();
    });

    let reply = transact(socket_path.as_path(), &hello(1));
    server_thread.join().unwrap();

    assert!(reply.ok);
    assert_eq!(reply.data, serde_json::json!({"queued": true}));
}

#[test]
fn listener_can_stop_accepting_and_remove_its_runtime_socket_for_graceful_shutdown() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();

    server.set_nonblocking(true).unwrap();
    assert_eq!(
        server
            .serve_publisher(&mut PublisherGate::default())
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    server.remove_socket().unwrap();
    assert!(!socket_path.as_path().exists());
}

#[test]
fn listener_recovers_a_stale_socket_only_when_no_daemon_is_listening() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let stale_listener = UnixListener::bind(socket_path.as_path()).unwrap();
    drop(stale_listener);

    let server = IpcServer::bind(config).unwrap();

    assert!(socket_path.as_path().exists());
    server.remove_socket().unwrap();
}

#[test]
fn listener_keeps_an_active_daemon_socket_instead_of_unlinking_it() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config.clone()).unwrap();
    let server_thread = thread::spawn(move || {
        server
            .serve_message_with(
                &mut PublisherGate::default(),
                |message| ReplyEnvelope::accepted(message.request_id, serde_json::json!({})),
                |request_id| {
                    ReplyEnvelope::accepted(request_id, serde_json::json!({"healthy": true}))
                },
            )
            .unwrap();
    });

    let error = match IpcServer::bind(config) {
        Ok(_) => panic!("active socket must not be replaced"),
        Err(error) => error,
    };

    assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
    assert!(socket_path.as_path().exists());
    server_thread.join().unwrap();
}

#[test]
fn reply_disconnect_errors_are_recoverable_client_failures() {
    for kind in [
        io::ErrorKind::BrokenPipe,
        io::ErrorKind::ConnectionReset,
        io::ErrorKind::ConnectionAborted,
        io::ErrorKind::NotConnected,
    ] {
        assert!(is_recoverable_reply_error(&io::Error::from(kind)));
    }
    assert!(!is_recoverable_reply_error(&io::Error::other(
        "storage failure"
    )));
}

#[test]
fn listener_discards_a_reply_disconnect_and_serves_the_next_client() {
    let temp_socket = TempSocket::new();
    let config = IpcConfig::for_runtime(temp_socket.runtime_dir());
    let socket_path = SocketPath::from_runtime(temp_socket.runtime_dir());
    let server = IpcServer::bind(config).unwrap();
    let server_thread = thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        server.serve_publisher(&mut publishers).unwrap();
        server.serve_publisher(&mut publishers).unwrap();
        server.recoverable_reply_failures()
    });

    let mut disconnected = UnixStream::connect(socket_path.as_path()).unwrap();
    disconnected.write_all(hello(1).as_bytes()).unwrap();
    disconnected.shutdown(Shutdown::Both).unwrap();
    drop(disconnected);

    let later_reply = transact(socket_path.as_path(), &hello(2));

    assert!(later_reply.ok);
    assert_eq!(server_thread.join().unwrap(), 1);
}
