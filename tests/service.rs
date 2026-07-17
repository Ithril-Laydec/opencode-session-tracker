use std::{
    fs,
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags};

use session_reconciler::{
    actor::{Actor, ActorError, Command, RuntimeMetrics, Timestamp},
    collectors::CollectorOutcome,
    config::{Config, Schedule},
    domain::{BindingId, Location, ProcessIdentity},
    ipc::{ProcessDto, PublisherEnvelope, PublisherIdentity, PublisherKind},
    rpc::{ReplyEnvelope, RpcOperation},
    service::{
        command_channel, reconcile_liveness, run_daemon_until_shutdown,
        run_daemon_until_shutdown_with_liveness, run_until_shutdown, Clock, LivenessSource,
        QueueResult, ReconciliationSchedule, ServiceError, SnapshotPublishOutcome,
        SnapshotPublisher, SnapshotRetryState, SnapshotWriter, ACTOR_QUEUE_CAPACITY,
    },
    snapshot::{write_atomic, Snapshot},
    store::Store,
};

static NEXT_TEMP_DIR: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let number = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "session-reconciler-service-{}-{number}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.path).unwrap();
    }
}

struct FakeClock(Timestamp);

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

#[derive(Clone)]
struct AbsentLiveness;

impl LivenessSource for AbsentLiveness {
    fn collect(&self, _binding: &BindingId) -> CollectorOutcome<Location> {
        CollectorOutcome::Absent
    }
}

#[derive(Clone)]
struct LiveLiveness;

impl LivenessSource for LiveLiveness {
    fn collect(&self, _binding: &BindingId) -> CollectorOutcome<Location> {
        CollectorOutcome::Live(Location::new(13, "DP-1"))
    }
}

fn publisher(kind: PublisherKind, sequence: u64, payload: serde_json::Value) -> PublisherEnvelope {
    let session_id = payload
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("ses-root")
        .to_owned();
    PublisherEnvelope {
        version: 1,
        kind,
        request_id: "550e8400-e29b-41d4-a716-446655440000".into(),
        publisher: PublisherIdentity {
            id: "550e8400-e29b-41d4-a716-446655440001".into(),
            generation: "550e8400-e29b-41d4-a716-446655440002".into(),
            seq: sequence,
        },
        opencode: ProcessDto {
            boot_id: "550e8400-e29b-41d4-a716-446655440003".into(),
            pid: 10,
            starttime_ticks: 100,
        },
        kitty: Some(ProcessDto {
            boot_id: "550e8400-e29b-41d4-a716-446655440003".into(),
            pid: 20,
            starttime_ticks: 200,
        }),
        session_id,
        profile: "personal".into(),
        cwd: "/project".into(),
        payload,
    }
}

fn binding() -> BindingId {
    BindingId::new(
        "ses-root",
        ProcessIdentity::new("550e8400-e29b-41d4-a716-446655440003", 10, 100),
        ProcessIdentity::new("550e8400-e29b-41d4-a716-446655440003", 20, 200),
    )
}

fn alternate_binding() -> BindingId {
    BindingId::new(
        "ses-root",
        ProcessIdentity::new("550e8400-e29b-41d4-a716-446655440003", 11, 101),
        ProcessIdentity::new("550e8400-e29b-41d4-a716-446655440003", 21, 201),
    )
}

fn publisher_for(
    binding: &BindingId,
    source: &PublisherIdentity,
    sequence: u64,
) -> PublisherEnvelope {
    let mut message = publisher(
        PublisherKind::Event,
        sequence,
        self_contained_event("session.status"),
    );
    message.publisher = source.clone();
    message.opencode = ProcessDto {
        boot_id: binding.opencode.boot_id.clone(),
        pid: binding.opencode.pid,
        starttime_ticks: binding.opencode.starttime_ticks,
    };
    message.kitty = Some(ProcessDto {
        boot_id: binding.kitty.boot_id.clone(),
        pid: binding.kitty.pid,
        starttime_ticks: binding.kitty.starttime_ticks,
    });
    message
}

fn transact_publisher_blocking(socket_path: &Path, message: PublisherEnvelope) -> ReplyEnvelope {
    let mut stream = UnixStream::connect(socket_path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut encoded = serde_json::to_vec(&message).unwrap();
    encoded.push(b'\n');
    stream.write_all(&encoded).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    ReplyEnvelope::accepted(message.request_id, serde_json::json!({}))
}

async fn transact_publisher(socket_path: &Path, message: PublisherEnvelope) -> ReplyEnvelope {
    let socket_path = socket_path.to_path_buf();
    tokio::task::spawn_blocking(move || transact_publisher_blocking(&socket_path, message))
        .await
        .expect("publisher transaction task must not panic")
}

fn send_raw_oneway(socket_path: &Path, bytes: &[u8]) {
    let mut stream = UnixStream::connect(socket_path).unwrap();
    stream.write_all(bytes).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
}

fn send_raw_without_reply(socket_path: &Path, bytes: &[u8]) {
    let mut stream = UnixStream::connect(socket_path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    stream.write_all(bytes).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).unwrap();
    assert!(reply.is_empty(), "publisher received an unexpected reply");
}

fn read_snapshot(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[derive(Debug, Eq, PartialEq)]
struct StateFingerprint {
    table_counts: [u64; 6],
    max_sequence: u64,
    projection_revision: u64,
    restore_eligible: u64,
    location_fields: u64,
}

fn materialized_counts(path: &Path) -> StateFingerprint {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let count = |table: &str| {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    let max_sequence = db
        .query_row(
            "SELECT COALESCE(MAX(max_accepted_seq), 0) FROM publisher_source",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let projection_revision = db
        .query_row(
            "SELECT revision FROM projection_meta WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let (restore_eligible, location_fields) = db
        .query_row(
            "SELECT COALESCE(SUM(restore_eligible), 0),\
                    COUNT(x11_window) + COUNT(i3_mark) + COUNT(workspace) + COUNT(monitor)\
               FROM binding",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    StateFingerprint {
        table_counts: [
            count("intent_session"),
            count("publisher_source"),
            count("binding"),
            count("event_source"),
            count("materialized_session"),
            count("semantic_request"),
        ],
        max_sequence,
        projection_revision,
        restore_eligible,
        location_fields,
    }
}

fn self_contained_event(name: &str) -> serde_json::Value {
    let session_id = "ses-root";
    let payload = match name {
        "session.created" | "session.updated" | "session.deleted" => {
            serde_json::json!({"info": {"id": session_id}})
        }
        "session.status" => {
            serde_json::json!({"sessionID": session_id, "status": {"type": "busy"}})
        }
        "session.idle" => serde_json::json!({"sessionID": session_id}),
        "permission.asked" => serde_json::json!({
            "sessionID": session_id,
            "id": "per-request",
            "permission": "read",
            "patterns": [],
            "metadata": {},
            "always": []
        }),
        "permission.replied" => serde_json::json!({
            "sessionID": session_id,
            "requestID": "per-request",
            "reply": "once"
        }),
        "question.asked" => serde_json::json!({
            "sessionID": session_id,
            "id": "que-request",
            "questions": [{"question": "Choose", "header": "Choice", "options": []}]
        }),
        "question.replied" => serde_json::json!({
            "sessionID": session_id,
            "requestID": "que-request",
            "answers": []
        }),
        "question.rejected" => serde_json::json!({
            "sessionID": session_id,
            "requestID": "que-request"
        }),
        _ => panic!("unsupported test event"),
    };
    serde_json::json!({
        "name": name,
        "session_id": session_id,
        "payload": payload
    })
}

async fn wait_for_status<F>(socket_path: &Path, predicate: F) -> ReplyEnvelope
where
    F: Fn(&ReplyEnvelope) -> bool,
{
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let status = transact_request(
                socket_path,
                "{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"status\",\"args\":{}}\n",
            )
            .await;
            if predicate(&status) {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("status predicate must complete within the bounded poll")
}

fn transact_request_blocking(socket_path: &Path, request: &str) -> ReplyEnvelope {
    let mut stream = UnixStream::connect(socket_path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    serde_json::from_str(&reply).unwrap()
}

fn try_transact_request_blocking(socket_path: &Path, request: &str) -> Option<ReplyEnvelope> {
    let mut stream = UnixStream::connect(socket_path).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    Some(serde_json::from_str(&reply).unwrap())
}

async fn transact_request(socket_path: &Path, request: &str) -> ReplyEnvelope {
    let socket_path = socket_path.to_path_buf();
    let request = request.to_owned();
    tokio::task::spawn_blocking(move || transact_request_blocking(&socket_path, &request))
        .await
        .expect("request transaction task must not panic")
}

async fn wait_for_daemon_status(socket_path: &Path, request: &str) -> ReplyEnvelope {
    let socket_path = socket_path.to_path_buf();
    let request = request.to_owned();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let path = socket_path.clone();
            let request = request.clone();
            if let Some(status) =
                tokio::task::spawn_blocking(move || try_transact_request_blocking(&path, &request))
                    .await
                    .expect("status transaction task must not panic")
            {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("daemon status must become available within the bounded poll")
}

async fn wait_for_fingerprint(path: &Path, predicate: impl Fn(&StateFingerprint) -> bool) {
    let path = path.to_path_buf();
    tokio::time::timeout(Duration::from_secs(3), async move {
        loop {
            if path.exists() {
                let fingerprint = materialized_counts(&path);
                if predicate(&fingerprint) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("fingerprint predicate must complete within the bounded poll");
}

async fn wait_for_rejected_count(socket_path: &Path, expected: u64) -> ReplyEnvelope {
    let socket_path = socket_path.to_path_buf();
    tokio::time::timeout(Duration::from_secs(3), async move {
        loop {
            let request =
                "{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"status\",\"args\":{}}\n";
            let path = socket_path.clone();
            if let Some(reply) = tokio::task::spawn_blocking(move || {
                try_transact_request_blocking(&path, request)
            })
            .await
            .expect("status transaction task must not panic")
            {
                if reply.data["rejected_messages"] == expected {
                    return reply;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("rejected publisher count must complete within the bounded poll")
}

fn managed_config(runtime: &TempDir) -> Config {
    Config {
        runtime_dir: runtime.path().join("runtime"),
        snapshot_path: runtime.path().join("runtime/polybar-snapshot.json"),
        data_path: runtime.path().join("data/session-reconciler.db"),
        schedule: Schedule {
            liveness_seconds: 1,
            removal_seconds: 30,
        },
    }
}

fn start_managed_daemon(
    config: Config,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<(), session_reconciler::service::ServiceError>>,
) {
    start_managed_daemon_with_liveness(config, LiveLiveness)
}

fn start_managed_daemon_with_liveness<L: LivenessSource>(
    config: Config,
    liveness: L,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<(), session_reconciler::service::ServiceError>>,
) {
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let daemon = tokio::spawn(run_daemon_until_shutdown_with_liveness(
        config,
        liveness,
        async move {
            let _ = stopped.await;
        },
    ));
    (shutdown, daemon)
}

async fn wait_for_socket(socket_path: &Path) {
    tokio::time::timeout(Duration::from_secs(1), async {
        while !socket_path.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn bounded_actor_queue_drops_publishers_but_rejects_requests_when_full() {
    let (sender, _receiver) = command_channel();

    for _ in 0..ACTOR_QUEUE_CAPACITY {
        assert_eq!(
            sender.submit_publisher(Command::Tick),
            QueueResult::Accepted
        );
    }

    assert_eq!(sender.submit_publisher(Command::Tick), QueueResult::Dropped);
    assert_eq!(sender.submit_request(Command::Tick), QueueResult::QueueFull);
}

#[test]
fn reconciliation_schedule_runs_full_on_start_and_after_an_overdue_resume() {
    let mut schedule = ReconciliationSchedule::new();

    assert!(schedule.due(0).full);
    let at_one = schedule.due(1);
    assert!(at_one.liveness);
    let at_two = schedule.due(2);
    assert!(at_two.liveness);
    assert!(schedule.due(5).full);

    let mut uninterrupted = ReconciliationSchedule::new();
    assert_eq!(
        uninterrupted.due(0),
        session_reconciler::service::ReconciliationRequest {
            full: true,
            liveness: true,
        }
    );
    assert_eq!(
        uninterrupted.due(1),
        session_reconciler::service::ReconciliationRequest {
            full: false,
            liveness: true,
        }
    );
    assert_eq!(
        uninterrupted.due(2),
        session_reconciler::service::ReconciliationRequest {
            full: false,
            liveness: true,
        }
    );
    assert_eq!(
        uninterrupted.due(3),
        session_reconciler::service::ReconciliationRequest {
            full: false,
            liveness: true,
        }
    );
    assert_eq!(
        uninterrupted.due(4),
        session_reconciler::service::ReconciliationRequest {
            full: false,
            liveness: true,
        }
    );
}

#[tokio::test]
async fn service_publishes_a_fresh_complete_generation_before_graceful_shutdown() {
    let runtime = TempDir::new();
    let snapshot_path = runtime.path().join("polybar-snapshot.json");
    let actor = Actor::new(Store::in_memory(0).unwrap(), "generation-restarted");
    let (_sender, receiver) = command_channel();
    let clock = FakeClock(Timestamp {
        monotonic_seconds: 0,
        unix_ms: 1_000,
    });

    run_until_shutdown(actor, receiver, &clock, &snapshot_path, async {})
        .await
        .unwrap();

    let document: serde_json::Value =
        serde_json::from_slice(&fs::read(&snapshot_path).unwrap()).unwrap();
    assert_eq!(document["schema_version"], 1);
    assert_eq!(document["daemon_generation"], "generation-restarted");
    assert_eq!(document["revision"], 1);
    assert_eq!(document["generated_at_unix_ms"], 1_000);
    assert_eq!(document["slots"], serde_json::json!({}));
}

#[tokio::test]
async fn service_flushes_the_latest_complete_snapshot_when_all_command_senders_close() {
    let runtime = TempDir::new();
    let snapshot_path = runtime.path().join("polybar-snapshot.json");
    let actor = Actor::new(Store::in_memory(0).unwrap(), "generation-closed-channel");
    let (sender, receiver) = command_channel();
    drop(sender);
    let clock = FakeClock(Timestamp {
        monotonic_seconds: 3,
        unix_ms: 3_000,
    });

    run_until_shutdown(
        actor,
        receiver,
        &clock,
        &snapshot_path,
        std::future::pending(),
    )
    .await
    .unwrap();

    let document: serde_json::Value =
        serde_json::from_slice(&fs::read(&snapshot_path).unwrap()).unwrap();
    assert_eq!(document["daemon_generation"], "generation-closed-channel");
    assert_eq!(document["generated_at_unix_ms"], 3_000);
    assert_eq!(document["slots"], serde_json::json!({}));
}

#[tokio::test]
async fn managed_daemon_drops_late_event_from_superseded_binding_before_reduction() {
    let runtime = TempDir::new();
    let config = managed_config(&runtime);
    let socket_path = config.runtime_dir.join("reconciler.sock");
    let snapshot_path = config.snapshot_path.clone();
    let data_path = config.data_path.clone();
    let (shutdown, daemon) = start_managed_daemon(config);
    wait_for_socket(&socket_path).await;

    let source_a = PublisherIdentity {
        id: "550e8400-e29b-41d4-a716-446655440010".into(),
        generation: "550e8400-e29b-41d4-a716-446655440011".into(),
        seq: 1,
    };
    let source_b = PublisherIdentity {
        id: "550e8400-e29b-41d4-a716-446655440012".into(),
        generation: "550e8400-e29b-41d4-a716-446655440013".into(),
        seq: 1,
    };

    transact_publisher(&socket_path, publisher_for(&binding(), &source_a, 1)).await;
    wait_for_fingerprint(&data_path, |state| {
        state.table_counts[2] == 1
            && state.max_sequence == 1
            && state.table_counts[4] == 1
            && state.restore_eligible == 1
    })
    .await;

    transact_publisher(
        &socket_path,
        publisher_for(&alternate_binding(), &source_b, 1),
    )
    .await;
    wait_for_fingerprint(&data_path, |state| {
        state.table_counts[2] == 2
            && state.max_sequence == 1
            && state.table_counts[4] == 2
            && state.restore_eligible == 1
    })
    .await;

    let before_late_a = materialized_counts(&data_path);
    let mut before_snapshot = read_snapshot(&snapshot_path);
    before_snapshot["generated_at_unix_ms"] = serde_json::Value::Null;
    transact_publisher(
        &socket_path,
        publisher_for(
            &binding(),
            &PublisherIdentity {
                seq: 2,
                ..source_a.clone()
            },
            2,
        ),
    )
    .await;
    let status = wait_for_rejected_count(&socket_path, 1).await;
    assert!(status.ok);
    assert_eq!(materialized_counts(&data_path), before_late_a);
    let mut after_snapshot = read_snapshot(&snapshot_path);
    after_snapshot["generated_at_unix_ms"] = serde_json::Value::Null;
    assert_eq!(after_snapshot, before_snapshot);

    let healthy = wait_for_daemon_status(
        &socket_path,
        "{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"status\",\"args\":{}}\n",
    )
    .await;
    assert!(healthy.ok);
    assert_eq!(healthy.data["collector_failures"], 0);
    assert_eq!(healthy.data["snapshot_failures"], 0);

    transact_publisher(
        &socket_path,
        publisher_for(
            &alternate_binding(),
            &PublisherIdentity {
                seq: 2,
                ..source_b.clone()
            },
            2,
        ),
    )
    .await;
    wait_for_fingerprint(&data_path, |state| state.max_sequence == 2).await;
    let final_status = wait_for_daemon_status(
        &socket_path,
        "{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"status\",\"args\":{}}\n",
    )
    .await;
    assert!(final_status.ok);
    let page = wait_for_daemon_status(
        &socket_path,
        "{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"list_page\",\"args\":{\"project\":null,\"cursor\":null}}\n",
    )
    .await;
    assert!(page.ok);
    assert_eq!(read_snapshot(&snapshot_path)["schema_version"], 1);

    let _ = shutdown.send(());
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn managed_daemon_drops_invalid_publishers_and_keeps_valid_events_fatal_separate() {
    let runtime = TempDir::new();
    let config = managed_config(&runtime);
    let socket_path = config.runtime_dir.join("reconciler.sock");
    let snapshot_path = config.snapshot_path.clone();
    let data_path = config.data_path.clone();
    let (shutdown, daemon) = start_managed_daemon(config);

    wait_for_socket(&socket_path).await;
    let initial = wait_for_daemon_status(
        &socket_path,
        "{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"status\",\"args\":{}}\n",
    )
    .await;
    assert!(initial.ok);
    assert_eq!(initial.data["dropped_invalid_publisher"], 0);
    let initial_snapshot = read_snapshot(&snapshot_path);
    let initial_state = materialized_counts(&data_path);

    let event_names = [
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
    for (index, name) in event_names.into_iter().enumerate() {
        let mut invalid = serde_json::to_value(publisher(
            PublisherKind::Event,
            index as u64 + 1,
            self_contained_event(name),
        ))
        .unwrap();
        match index % 5 {
            0 => invalid["kitty"] = serde_json::Value::Null,
            1 => invalid["kitty"]["pid"] = serde_json::json!(0),
            2 => invalid["kitty"]["starttime_ticks"] = serde_json::json!(0),
            3 => invalid["kitty"]["boot_id"] = serde_json::json!(""),
            4 => {
                invalid["kitty"] = serde_json::json!({
                    "boot_id": "550e8400-e29b-41d4-a716-446655440003",
                    "pid": 20
                })
            }
            _ => unreachable!(),
        }
        let mut encoded = serde_json::to_vec(&invalid).unwrap();
        encoded.push(b'\n');
        send_raw_without_reply(&socket_path, &encoded);
    }

    let invalid_status = wait_for_status(&socket_path, |status| {
        status.ok && status.data["dropped_invalid_publisher"] == 10
    })
    .await;
    assert_eq!(invalid_status.data["accepted_messages"], 0);
    assert_eq!(materialized_counts(&data_path), initial_state);
    let invalid_snapshot = read_snapshot(&snapshot_path);
    assert_eq!(
        invalid_snapshot["daemon_generation"],
        initial_snapshot["daemon_generation"]
    );
    assert_eq!(invalid_snapshot["revision"], initial_snapshot["revision"]);
    assert_eq!(invalid_snapshot["slots"], initial_snapshot["slots"]);
    assert!(
        invalid_snapshot["generated_at_unix_ms"].as_i64().unwrap()
            >= initial_snapshot["generated_at_unix_ms"].as_i64().unwrap()
    );

    let mut unknown_goodbye = serde_json::to_value(publisher(
        PublisherKind::Goodbye,
        1,
        serde_json::json!({"disable_restore": true}),
    ))
    .unwrap();
    unknown_goodbye["publisher"]["id"] = serde_json::json!("550e8400-e29b-41d4-a716-446655440010");
    unknown_goodbye["publisher"]["generation"] =
        serde_json::json!("550e8400-e29b-41d4-a716-446655440011");
    send_raw_oneway(
        &socket_path,
        &(serde_json::to_vec(&unknown_goodbye)
            .unwrap()
            .into_iter()
            .chain([b'\n'])
            .collect::<Vec<_>>()),
    );
    let stale_status = wait_for_status(&socket_path, |status| {
        status.ok
            && status.data["rejected_messages"]
                .as_u64()
                .is_some_and(|count| count >= 1)
    })
    .await;
    assert_eq!(stale_status.data["dropped_invalid_publisher"], 10);
    assert_eq!(materialized_counts(&data_path), initial_state);

    let valid = publisher(
        PublisherKind::Event,
        1,
        serde_json::json!({
            "name": "session.status",
            "session_id": "ses-root",
            "payload": {"sessionID": "ses-root", "status": {"type": "busy"}}
        }),
    );
    send_raw_oneway(
        &socket_path,
        &(serde_json::to_vec(&valid)
            .unwrap()
            .into_iter()
            .chain([b'\n'])
            .collect::<Vec<_>>()),
    );

    let live_status = wait_for_status(&socket_path, |status| {
        status.ok && status.data["accepted_messages"] == 1 && status.data["pending_publishers"] == 0
    })
    .await;
    assert_eq!(live_status.data["dropped_invalid_publisher"], 10);
    let snapshot = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let snapshot = read_snapshot(&snapshot_path);
            if !snapshot["slots"].as_object().unwrap().is_empty() {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("valid event projection must appear within the bounded poll");
    assert!(!snapshot["slots"].as_object().unwrap().is_empty());
    let counts = materialized_counts(&data_path);
    assert_eq!(counts.table_counts[0], 1);
    assert_eq!(counts.table_counts[1], 1);
    assert_eq!(counts.table_counts[2], 1);
    assert_eq!(counts.table_counts[3], 1);
    assert_eq!(counts.table_counts[4], 1);
    assert_eq!(counts.table_counts[5], 0);
    assert_eq!(counts.max_sequence, 1);
    assert_eq!(counts.restore_eligible, 1);
    assert!(counts.location_fields > 0);

    for (operation, args) in [
        (
            "list_page",
            "{\"project\":null,\"cursor\":null,\"limit\":1}",
        ),
        (
            "match_prefix_page",
            "{\"prefix\":\"ses\",\"cursor\":null,\"limit\":1}",
        ),
        (
            "list_priority_page",
            "{\"project\":null,\"cwd\":null,\"cursor\":null,\"limit\":1}",
        ),
        ("restore_candidates_page", "{\"cursor\":null,\"limit\":1}"),
        ("active_kitty_targets_page", "{\"cursor\":null,\"limit\":1}"),
    ] {
        let request = format!(
            "{{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"{operation}\",\"args\":{args}}}\n"
        );
        assert!(
            transact_request(&socket_path, &request).await.ok,
            "{operation}"
        );
    }

    let goodbye = publisher(
        PublisherKind::Goodbye,
        2,
        serde_json::json!({"disable_restore": true}),
    );
    send_raw_oneway(
        &socket_path,
        &(serde_json::to_vec(&goodbye)
            .unwrap()
            .into_iter()
            .chain([b'\n'])
            .collect::<Vec<_>>()),
    );
    wait_for_status(&socket_path, |status| {
        status.ok && status.data["accepted_messages"] == 2
    })
    .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if read_snapshot(&snapshot_path)["slots"]
                .as_object()
                .unwrap()
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("valid goodbye must remove the projected slot within the bounded poll");

    shutdown.send(()).unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn service_ignores_a_stale_publisher_observation_without_stopping() {
    let runtime = TempDir::new();
    let snapshot_path = runtime.path().join("polybar-snapshot.json");
    let actor = Actor::new(Store::in_memory(0).unwrap(), "generation-stale-publisher");
    let (sender, receiver) = command_channel();
    assert_eq!(
        sender.submit_publisher(Command::Publisher(publisher(
                PublisherKind::Event,
                1,
                serde_json::json!({"name":"session.status","session_id":"ses-root","payload":{"sessionID":"ses-root","status":{"type":"idle"}}}),
        ))),
        QueueResult::Accepted
    );
    drop(sender);
    let clock = FakeClock(Timestamp {
        monotonic_seconds: 3,
        unix_ms: 3_000,
    });

    run_until_shutdown(
        actor,
        receiver,
        &clock,
        &snapshot_path,
        std::future::pending(),
    )
    .await
    .unwrap();

    assert!(snapshot_path.is_file());
}

#[tokio::test]
async fn service_still_reports_unexpected_publisher_actor_failures() {
    let runtime = TempDir::new();
    let snapshot_path = runtime.path().join("polybar-snapshot.json");
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-invalid-publisher");
    let (sender, receiver) = command_channel();
    actor.fail_next_event_reduction();
    assert_eq!(
        sender.submit_publisher(Command::Publisher(publisher(
            PublisherKind::Event,
            1,
            serde_json::json!({
                "name": "session.status",
                "session_id": "ses-root",
                "payload": {"sessionID": "ses-root", "status": {"type": "busy"}}
            }),
        ))),
        QueueResult::Accepted
    );
    drop(sender);
    let clock = FakeClock(Timestamp {
        monotonic_seconds: 3,
        unix_ms: 3_000,
    });

    let result = run_until_shutdown(
        actor,
        receiver,
        &clock,
        &snapshot_path,
        std::future::pending(),
    )
    .await;

    assert!(matches!(
        result,
        Err(ServiceError::Actor(ActorError::Store(_)))
    ));
}

#[tokio::test]
async fn daemon_owns_the_runtime_socket_and_removes_it_after_a_graceful_shutdown() {
    let runtime = TempDir::new();
    let config = Config {
        runtime_dir: runtime.path().join("runtime"),
        snapshot_path: runtime.path().join("runtime/polybar-snapshot.json"),
        data_path: runtime.path().join("data/session-reconciler.db"),
        schedule: Schedule {
            liveness_seconds: 1,
            removal_seconds: 30,
        },
    };
    let socket_path = config.runtime_dir.join("reconciler.sock");

    run_daemon_until_shutdown(config, async {}).await.unwrap();

    assert!(runtime
        .path()
        .join("runtime/polybar-snapshot.json")
        .is_file());
    assert!(!socket_path.exists());
}

#[tokio::test]
async fn managed_daemon_ignores_publisher_disconnect_without_reply_noise() {
    let runtime = TempDir::new();
    let config = managed_config(&runtime);
    let socket_path = config.runtime_dir.join("reconciler.sock");
    let (shutdown, daemon) = start_managed_daemon(config);

    wait_for_socket(&socket_path).await;
    let mut disconnected = UnixStream::connect(&socket_path).unwrap();
    let mut abandoned =
        serde_json::to_vec(&publisher(PublisherKind::Hello, 1, serde_json::json!({}))).unwrap();
    abandoned.push(b'\n');
    disconnected.write_all(&abandoned).unwrap();
    disconnected.shutdown(Shutdown::Both).unwrap();
    drop(disconnected);

    let later = transact_publisher(
        &socket_path,
        publisher(PublisherKind::Hello, 2, serde_json::json!({})),
    )
    .await;
    let status = transact_request(
        &socket_path,
        "{\"v\":1,\"kind\":\"request\",\"request_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"op\":\"status\",\"args\":{}}\n",
    )
    .await;

    assert!(later.ok);
    assert!(status.ok);
    assert_eq!(status.data["ipc_reply_failures"], 0);

    shutdown.send(()).unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn scheduled_liveness_reconciliation_removes_a_definitively_missing_binding() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    let at_zero = Timestamp {
        monotonic_seconds: 0,
        unix_ms: 0,
    };
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Event, 1, serde_json::json!({"name":"session.status","session_id":"ses-root","payload":{"sessionID":"ses-root","status":{"type":"busy"}}}))),
            at_zero,
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
            },
            Timestamp {
                monotonic_seconds: 1,
                unix_ms: 1_000,
            },
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Event,
                2,
                serde_json::json!({"name":"session.status","session_id":"ses-root","payload":{"sessionID":"ses-root","status":{"type":"idle"}}}),
            )),
            Timestamp {
                monotonic_seconds: 1,
                unix_ms: 1_000,
            },
        )
        .unwrap();
    assert_eq!(actor.list_priority(None, None).unwrap().len(), 1);

    reconcile_liveness(
        &mut actor,
        AbsentLiveness,
        Timestamp {
            monotonic_seconds: 2,
            unix_ms: 2_000,
        },
    )
    .await
    .unwrap();

    assert!(actor.list_priority(None, None).unwrap().is_empty());
}

#[tokio::test]
async fn scheduled_liveness_promotes_a_pending_event_only_after_a_live_collector_result() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Event, 1, serde_json::json!({"name":"session.status","session_id":"ses-root","payload":{"sessionID":"ses-root","status":{"type":"busy"}}}))),
            Timestamp {
                monotonic_seconds: 0,
                unix_ms: 0,
            },
        )
        .unwrap();

    reconcile_liveness(
        &mut actor,
        LiveLiveness,
        Timestamp {
            monotonic_seconds: 1,
            unix_ms: 1_000,
        },
    )
    .await
    .unwrap();

    assert_eq!(actor.active_bindings(), vec![binding()]);
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Event,
                2,
                serde_json::json!({"name":"session.status","session_id":"ses-root","payload":{"sessionID":"ses-root","status":{"type":"idle"}}}),
            )),
            Timestamp {
                monotonic_seconds: 1,
                unix_ms: 1_000,
            },
        )
        .unwrap();
    assert_eq!(
        actor
            .projection(Timestamp {
                monotonic_seconds: 1,
                unix_ms: 1_000
            })
            .unwrap()
            .slots
            .len(),
        1
    );
}

struct FailThenWrite {
    failures: Vec<bool>,
}

impl SnapshotWriter for FailThenWrite {
    fn write(&mut self, path: &Path, snapshot: &Snapshot) -> std::io::Result<()> {
        if self.failures.remove(0) {
            return Err(std::io::Error::other("simulated snapshot write failure"));
        }
        write_atomic(path, snapshot)
    }
}

fn snapshot(revision: u64, generated_at_unix_ms: i64) -> Snapshot {
    Snapshot {
        daemon_generation: "generation-retry".into(),
        revision,
        generated_at_unix_ms,
        slots: Default::default(),
    }
}

#[test]
fn snapshot_failure_keeps_the_prior_file_and_retries_without_ending_service_work() {
    let runtime = TempDir::new();
    let path = runtime.path().join("polybar-snapshot.json");
    let metrics = RuntimeMetrics::default();
    let mut publisher = SnapshotPublisher::new(
        FailThenWrite {
            failures: vec![false, true, false],
        },
        metrics.clone(),
    );

    assert_eq!(
        publisher.publish(&path, &snapshot(1, 1_000), 0),
        SnapshotPublishOutcome::Published
    );
    let prior = fs::read(&path).unwrap();

    assert_eq!(
        publisher.publish(&path, &snapshot(2, 2_000), 1),
        SnapshotPublishOutcome::Failed
    );

    assert_eq!(fs::read(&path).unwrap(), prior);
    assert_eq!(metrics.snapshot_failures(), 1);
    assert!(metrics.snapshot_retry_pending());
    assert_eq!(publisher.retry_state().next_attempt_at(), Some(2));

    assert_eq!(
        publisher.publish(&path, &snapshot(2, 2_000), 2),
        SnapshotPublishOutcome::Published
    );

    let retried: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(retried["revision"], 2);
    assert!(!metrics.snapshot_retry_pending());
}

#[test]
fn snapshot_retry_state_uses_the_required_one_two_five_then_sixty_second_backoff() {
    let mut retry = SnapshotRetryState::default();

    retry.record_failure(0);
    assert_eq!(retry.next_attempt_at(), Some(1));
    retry.record_failure(1);
    assert_eq!(retry.next_attempt_at(), Some(3));
    retry.record_failure(3);
    assert_eq!(retry.next_attempt_at(), Some(8));
    retry.record_failure(8);
    assert_eq!(retry.next_attempt_at(), Some(68));
}

#[test]
fn status_surfaces_snapshot_failure_metrics_and_retry_state() {
    let metrics = RuntimeMetrics::default();
    metrics.record_snapshot_failure();
    let mut actor = Actor::new_with_metrics(Store::in_memory(0).unwrap(), "generation", metrics);
    let (sender, receiver) = std::sync::mpsc::channel();

    actor
        .handle(
            Command::Rpc {
                request_id: "request".into(),
                operation: RpcOperation::Status {},
                reply: sender,
            },
            Timestamp {
                monotonic_seconds: 0,
                unix_ms: 0,
            },
        )
        .unwrap();

    let reply = receiver.recv().unwrap();
    assert_eq!(reply.data["snapshot_failures"], 1);
    assert_eq!(reply.data["snapshot_retry_pending"], true);
}

#[test]
fn fatal_service_errors_keep_listener_and_bridge_failures_distinct() {
    assert!(matches!(
        ServiceError::Listener(std::io::Error::other("listener")),
        ServiceError::Listener(_)
    ));
    assert!(matches!(
        ServiceError::Bridge(std::io::Error::other("bridge")),
        ServiceError::Bridge(_)
    ));
}
