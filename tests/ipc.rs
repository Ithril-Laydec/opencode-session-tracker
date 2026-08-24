use std::{
    fs,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use session_reconciler::{
    ipc::{
        FixedPeerCredentials, IpcConfig, IpcServer, ProcessDto, PublisherEnvelope,
        PublisherIdentity, PublisherKind,
    },
    rpc::ReplyEnvelope,
};

static NEXT_SOCKET: AtomicUsize = AtomicUsize::new(0);

struct TempSocket(PathBuf);
impl TempSocket {
    fn new() -> Self {
        let id = NEXT_SOCKET.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "session-reconciler-oneway-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn socket(&self) -> PathBuf {
        self.0.join("reconciler.sock")
    }
}
impl Drop for TempSocket {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn event(name: &str, session: &str, sequence: u64) -> serde_json::Value {
    let opencode_pid = std::process::id();
    let payload = match name {
        "session.created" | "session.updated" | "session.deleted" => serde_json::json!({
            "info": {"id":session,"projectID":"project","directory":"/project","title":"title","version":"1","time":{"created":1,"updated":2}}
        }),
        "session.status" => serde_json::json!({"sessionID":session,"status":{"type":"busy"}}),
        "session.idle" => serde_json::json!({"sessionID":session}),
        "permission.asked" => {
            serde_json::json!({"id":format!("per_{sequence}"),"sessionID":session,"permission":"file.read","patterns":[],"metadata":{},"always":[]})
        }
        "permission.replied" => {
            serde_json::json!({"sessionID":session,"requestID":format!("per_{sequence}"),"reply":"once"})
        }
        "question.asked" => {
            serde_json::json!({"id":format!("que_{sequence}"),"sessionID":session,"questions":[]})
        }
        "question.replied" => {
            serde_json::json!({"sessionID":session,"requestID":format!("que_{sequence}"),"answers":[]})
        }
        "question.rejected" => {
            serde_json::json!({"sessionID":session,"requestID":format!("que_{sequence}")})
        }
        _ => serde_json::json!({}),
    };
    serde_json::json!({
        "v":1,"kind":"event","request_id":"550e8400-e29b-41d4-a716-446655440000",
        "publisher":{"id":"550e8400-e29b-41d4-a716-446655440001","generation":"550e8400-e29b-41d4-a716-446655440002","seq":sequence},
        "opencode":{"boot_id":"550e8400-e29b-41d4-a716-446655440003","pid":opencode_pid,"starttime_ticks":100},
        "kitty":{"boot_id":"550e8400-e29b-41d4-a716-446655440003","pid":20,"starttime_ticks":200},"session_id":session,"profile":"personal","cwd":"/project",
        "payload":{"name":name,"session_id":session,"payload":payload}
    })
}

#[test]
fn unix_peer_pid_must_match_claimed_opencode_pid_before_publisher_handoff() {
    let temporary = TempSocket::new();
    let socket = temporary.socket();
    let server = IpcServer::bind(IpcConfig::for_runtime(&temporary.0)).unwrap();
    let peer_pid = std::process::id();
    let thread = thread::spawn(move || {
        let mut accepted_pids = Vec::new();
        for _ in 0..2 {
            server
                .serve_publisher_with(&mut (), |message| {
                    accepted_pids.push(message.opencode.pid);
                    ReplyEnvelope::accepted(message.request_id, serde_json::json!({}))
                })
                .unwrap();
        }
        (accepted_pids, server.take_invalid_publisher_messages())
    });

    let mut forged = event("session.status", "ses_forged", 1);
    forged["opencode"]["pid"] = serde_json::json!(peer_pid + 1);
    send_oneway(&socket, forged);
    send_oneway(&socket, event("session.status", "ses_owned", 1));

    assert_eq!(thread.join().unwrap(), (vec![peer_pid], 1));
}

#[test]
fn explicit_peer_credential_fixture_drives_the_same_publisher_gate() {
    let temporary = TempSocket::new();
    let socket = temporary.socket();
    let server = IpcServer::bind(IpcConfig::for_runtime(&temporary.0)).unwrap();
    let thread = thread::spawn(move || {
        let mut accepted = false;
        server
            .serve_message_with_requests_using(
                &mut (),
                &FixedPeerCredentials::new(42),
                |message| {
                    accepted = true;
                    ReplyEnvelope::accepted(message.request_id, serde_json::json!({}))
                },
                |_| unreachable!(),
            )
            .unwrap();
        (accepted, server.take_invalid_publisher_messages())
    });

    let mut message = event("session.status", "ses_fixture", 1);
    message["opencode"]["pid"] = serde_json::json!(42);
    send_oneway(&socket, message);

    assert_eq!(thread.join().unwrap(), (true, 0));
}

fn send_oneway(socket: &Path, value: serde_json::Value) {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .write_all(serde_json::to_string(&value).unwrap().as_bytes())
        .unwrap();
    stream.write_all(b"\n").unwrap();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn send_and_collect(socket: &Path, bytes: &[u8]) -> Vec<u8> {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.write_all(bytes).unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    response
}

#[test]
fn first_event_is_one_way_and_all_ten_source_events_are_handed_off_without_hello_or_ack() {
    let temporary = TempSocket::new();
    let socket = temporary.socket();
    let server = IpcServer::bind(IpcConfig::for_runtime(&temporary.0)).unwrap();
    let names = [
        "session.created",
        "session.updated",
        "session.deleted",
        "session.status",
        "session.idle",
        "permission.asked",
        "permission.replied",
        "question.asked",
        "question.replied",
        "question.rejected",
    ];
    let thread = thread::spawn(move || {
        let mut accepted = Vec::new();
        for _ in 0..names.len() {
            server
                .serve_publisher_with(&mut (), |message| {
                    accepted.push((message.publisher.seq, message.payload["name"].clone()));
                    ReplyEnvelope::accepted(message.request_id, serde_json::json!({}))
                })
                .unwrap();
        }
        accepted
    });
    for (sequence, name) in names.iter().enumerate() {
        send_oneway(&socket, event(name, "ses_oneway", sequence as u64 + 1));
    }
    let accepted = thread.join().unwrap();
    assert_eq!(accepted.len(), 10);
    assert_eq!(
        accepted.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
        (1..=10).collect::<Vec<_>>()
    );
}

#[test]
fn malformed_event_drops_once_without_reserving_and_corrected_sequence_proceeds() {
    let temporary = TempSocket::new();
    let socket = temporary.socket();
    let server = IpcServer::bind(IpcConfig::for_runtime(&temporary.0)).unwrap();
    let thread = thread::spawn(move || {
        let mut accepted = Vec::new();
        for _ in 0..2 {
            server
                .serve_publisher_with(&mut (), |message| {
                    accepted.push(message.publisher.seq);
                    ReplyEnvelope::accepted(message.request_id, serde_json::json!({}))
                })
                .unwrap();
        }
        accepted
    });
    let mut malformed = event("session.status", "ses_oneway", 1);
    malformed["payload"]["payload"]["sessionID"] = serde_json::json!("ses_other");
    send_oneway(&socket, malformed);
    send_oneway(&socket, event("session.status", "ses_oneway", 1));
    assert_eq!(thread.join().unwrap(), vec![1]);
}

#[test]
fn child_envelope_requires_the_exact_child_payload_identity() {
    let child = "ses-child";
    let valid: PublisherEnvelope =
        serde_json::from_value(event("session.updated", child, 1)).unwrap();
    valid.validate().unwrap();

    let mut mismatched = event("session.updated", child, 2);
    mismatched["payload"]["session_id"] = serde_json::json!("ses-root");
    let mismatched: PublisherEnvelope = serde_json::from_value(mismatched).unwrap();
    assert!(mismatched.validate().is_err());
}

#[test]
fn detach_and_legacy_goodbye_are_admitted_but_unknown_kinds_are_rejected_before_handoff() {
    let temporary = TempSocket::new();
    let socket = temporary.socket();
    let server = IpcServer::bind(IpcConfig::for_runtime(&temporary.0)).unwrap();
    let thread = thread::spawn(move || {
        let mut accepted = Vec::new();
        for _ in 0..4 {
            server
                .serve_publisher_with(&mut (), |message| {
                    accepted.push(message.kind);
                    ReplyEnvelope::accepted(message.request_id, serde_json::json!({}))
                })
                .unwrap();
        }
        (accepted, server.take_invalid_publisher_messages())
    });

    let mut detach = event("session.idle", "ses_detach", 1);
    detach["kind"] = serde_json::json!("detach");
    detach["payload"] = serde_json::json!({"reason":"generic_dispose"});
    send_oneway(&socket, detach);

    let mut goodbye = event("session.idle", "ses_detach", 2);
    goodbye["kind"] = serde_json::json!("goodbye");
    goodbye["payload"] = serde_json::json!({"disable_restore":true});
    send_oneway(&socket, goodbye);

    let mut deprecated_false = event("session.idle", "ses_detach", 3);
    deprecated_false["kind"] = serde_json::json!("goodbye");
    deprecated_false["payload"] = serde_json::json!({"disable_restore":false});
    send_oneway(&socket, deprecated_false);

    let mut future = event("session.idle", "ses_detach", 4);
    future["kind"] = serde_json::json!("future_detach_v2");
    future["payload"] = serde_json::json!({});
    send_oneway(&socket, future);

    let (accepted, invalid) = thread.join().unwrap();
    assert_eq!(
        accepted,
        vec![
            PublisherKind::Detach,
            PublisherKind::Goodbye,
            PublisherKind::Goodbye
        ]
    );
    assert_eq!(invalid, 1);
}

#[test]
fn shared_typescript_detach_golden_decodes_and_validates_at_the_rust_boundary() {
    let envelope: PublisherEnvelope =
        serde_json::from_str(include_str!("fixtures/detach-v1.ndjson")).unwrap();

    assert_eq!(envelope.kind, PublisherKind::Detach);
    assert_eq!(envelope.publisher.seq, 2);
    assert_eq!(envelope.session_id, "ses_golden");
    assert_eq!(
        envelope.payload,
        serde_json::json!({"reason":"generic_dispose"})
    );
    envelope.validate().unwrap();
}

#[test]
fn obsolete_hello_and_invalid_publisher_shapes_are_dropped_before_handoff() {
    let temporary = TempSocket::new();
    let socket = temporary.socket();
    let server = IpcServer::bind(IpcConfig::for_runtime(&temporary.0)).unwrap();
    let thread = thread::spawn(move || {
        let mut handed_off = 0;
        for _ in 0..3 {
            server
                .serve_publisher_with(&mut (), |_| {
                    handed_off += 1;
                    ReplyEnvelope::accepted("unused", serde_json::json!({}))
                })
                .unwrap();
        }
        (handed_off, server.take_invalid_publisher_messages())
    });

    let mut hello = event("session.status", "ses_invalid", 1);
    hello["kind"] = serde_json::json!("hello");
    hello["kitty"] = serde_json::Value::Null;
    hello["payload"] = serde_json::json!({});
    send_oneway(&socket, hello);
    send_oneway(&socket, event("unsupported.event", "ses_invalid", 2));
    let goodbye = serde_json::to_value(PublisherEnvelope {
        version: 1,
        kind: PublisherKind::Goodbye,
        request_id: "550e8400-e29b-41d4-a716-446655440000".into(),
        publisher: PublisherIdentity {
            id: "550e8400-e29b-41d4-a716-446655440001".into(),
            generation: "550e8400-e29b-41d4-a716-446655440002".into(),
            seq: 3,
        },
        opencode: ProcessDto {
            boot_id: "550e8400-e29b-41d4-a716-446655440003".into(),
            pid: 10,
            starttime_ticks: 100,
        },
        kitty: None,
        session_id: "ses_invalid".into(),
        profile: "personal".into(),
        cwd: "/project".into(),
        payload: serde_json::json!({"disable_restore": true}),
    })
    .unwrap();
    send_oneway(&socket, goodbye);

    assert_eq!(thread.join().unwrap(), (0, 3));
}

#[test]
fn rpc_requests_still_receive_replies() {
    let temporary = TempSocket::new();
    let socket = temporary.socket();
    let server = IpcServer::bind(IpcConfig::for_runtime(&temporary.0)).unwrap();
    let thread = thread::spawn(move || {
        server
            .serve_message_with(
                &mut (),
                |_| unreachable!(),
                |request_id| {
                    ReplyEnvelope::accepted(request_id, serde_json::json!({"healthy":true}))
                },
            )
            .unwrap();
    });
    let mut stream = UnixStream::connect(&socket).unwrap();
    stream.write_all(br#"{"v":1,"kind":"request","request_id":"550e8400-e29b-41d4-a716-446655440000","op":"status","args":{}}
"#).unwrap();
    let mut response = String::new();
    std::io::Read::read_to_string(&mut stream, &mut response).unwrap();
    assert!(serde_json::from_str::<ReplyEnvelope>(&response).unwrap().ok);
    thread.join().unwrap();
}

#[test]
fn publisher_messages_never_receive_ack_bytes_but_rpc_remains_reply_based() {
    let temporary = TempSocket::new();
    let socket = temporary.socket();
    let server = IpcServer::bind(IpcConfig::for_runtime(&temporary.0)).unwrap();
    let thread = thread::spawn(move || {
        for _ in 0..2 {
            server
                .serve_publisher_with(&mut (), |message| {
                    ReplyEnvelope::accepted(message.request_id, serde_json::json!({}))
                })
                .unwrap();
        }
    });
    let valid = serde_json::to_vec(&event("session.idle", "ses_no_ack", 1)).unwrap();
    let mut valid_line = valid;
    valid_line.push(b'\n');
    assert!(send_and_collect(&socket, &valid_line).is_empty());
    assert!(send_and_collect(&socket, b"{\"kind\":\"event\",\"broken\":\n").is_empty());
    thread.join().unwrap();
}
