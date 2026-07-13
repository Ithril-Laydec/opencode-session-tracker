use std::{
    fs,
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use session_reconciler::{
    actor::{Actor, Command, InventoryRequest, Timestamp},
    collectors::CollectorOutcome,
    config::{Config, Schedule},
    domain::{BindingId, Location, ProcessIdentity},
    ipc::{ProcessDto, PublisherEnvelope, PublisherIdentity, PublisherKind},
    rpc::ReplyEnvelope,
    service::{
        command_channel, reconcile_due, reconcile_liveness, run_daemon_until_shutdown,
        run_daemon_until_shutdown_with_liveness, run_until_shutdown, Clock, InventoryRequester,
        LivenessSource, QueueResult, ReconciliationRequest, ReconciliationSchedule,
        ACTOR_QUEUE_CAPACITY,
    },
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

#[derive(Clone, Default)]
struct RecordingInventoryRequester(Arc<Mutex<Vec<InventoryRequest>>>);

impl InventoryRequester for RecordingInventoryRequester {
    fn request(&self, requests: &[InventoryRequest]) {
        self.0.lock().unwrap().extend_from_slice(requests);
    }
}

fn publisher(kind: PublisherKind, sequence: u64, payload: serde_json::Value) -> PublisherEnvelope {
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
        session_id: "ses-root".into(),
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

fn transact_publisher(socket_path: &Path, message: PublisherEnvelope) -> ReplyEnvelope {
    let mut stream = UnixStream::connect(socket_path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut encoded = serde_json::to_vec(&message).unwrap();
    encoded.push(b'\n');
    stream.write_all(&encoded).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    serde_json::from_str(&reply).unwrap()
}

fn inventory_requested(reply: &ReplyEnvelope) -> bool {
    reply.data["inventory_requested"].as_bool().unwrap_or(false)
}

fn managed_config(runtime: &TempDir) -> Config {
    Config {
        runtime_dir: runtime.path().join("runtime"),
        snapshot_path: runtime.path().join("runtime/polybar-snapshot.json"),
        data_path: runtime.path().join("data/session-reconciler.db"),
        schedule: Schedule {
            inventory_seconds: 2,
            semantic_degradation_seconds: 5,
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
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let daemon = tokio::spawn(run_daemon_until_shutdown_with_liveness(
        config,
        LiveLiveness,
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

    assert_eq!(schedule.due(0).full, true);
    let at_one = schedule.due(1);
    assert_eq!(at_one.inventory, false);
    assert_eq!(at_one.liveness, true);
    let at_two = schedule.due(2);
    assert_eq!(at_two.inventory, true);
    assert_eq!(at_two.liveness, true);
    assert_eq!(schedule.due(5).full, true);

    let mut uninterrupted = ReconciliationSchedule::new();
    assert_eq!(
        uninterrupted.due(0),
        session_reconciler::service::ReconciliationRequest {
            full: true,
            inventory: true,
            liveness: true,
        }
    );
    assert_eq!(
        uninterrupted.due(1),
        session_reconciler::service::ReconciliationRequest {
            full: false,
            inventory: false,
            liveness: true,
        }
    );
    assert_eq!(
        uninterrupted.due(2),
        session_reconciler::service::ReconciliationRequest {
            full: false,
            inventory: true,
            liveness: true,
        }
    );
    assert_eq!(
        uninterrupted.due(3),
        session_reconciler::service::ReconciliationRequest {
            full: false,
            inventory: false,
            liveness: true,
        }
    );
    assert_eq!(
        uninterrupted.due(4),
        session_reconciler::service::ReconciliationRequest {
            full: false,
            inventory: true,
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
async fn daemon_owns_the_runtime_socket_and_removes_it_after_a_graceful_shutdown() {
    let runtime = TempDir::new();
    let config = Config {
        runtime_dir: runtime.path().join("runtime"),
        snapshot_path: runtime.path().join("runtime/polybar-snapshot.json"),
        data_path: runtime.path().join("data/session-reconciler.db"),
        schedule: Schedule {
            inventory_seconds: 2,
            semantic_degradation_seconds: 5,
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
async fn managed_daemon_delivers_due_inventory_after_reconnect_without_stalling_on_a_backpressured_publisher(
) {
    let runtime = TempDir::new();
    let config = managed_config(&runtime);
    let socket_path = config.runtime_dir.join("reconciler.sock");
    let (shutdown, daemon) = start_managed_daemon(config);

    wait_for_socket(&socket_path).await;

    assert!(
        transact_publisher(
            &socket_path,
            publisher(PublisherKind::Hello, 1, serde_json::json!({}))
        )
        .ok
    );

    tokio::time::sleep(Duration::from_millis(1_900)).await;
    let mut stalled = UnixStream::connect(&socket_path).unwrap();
    stalled.write_all(b"{").unwrap();
    tokio::time::sleep(Duration::from_millis(350)).await;

    let request = transact_publisher(
        &socket_path,
        publisher(PublisherKind::Hello, 2, serde_json::json!({})),
    );
    assert!(request.ok);
    assert!(inventory_requested(&request));

    let inventory = transact_publisher(
        &socket_path,
        publisher(
            PublisherKind::Inventory,
            3,
            serde_json::json!({
                "sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}],
                "pending_permissions": [],
                "pending_questions": [],
            }),
        ),
    );
    assert!(inventory.ok);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let after_inventory = transact_publisher(
        &socket_path,
        publisher(
            PublisherKind::Event,
            4,
            serde_json::json!({"name": "session.status", "session_id": "ses-root"}),
        ),
    );
    assert!(after_inventory.ok);
    assert!(!inventory_requested(&after_inventory));

    drop(stalled);
    shutdown.send(()).unwrap();
    daemon.await.unwrap().unwrap();
}

#[tokio::test]
async fn managed_daemon_coalesces_a_due_inventory_request_until_the_actor_accepts_an_inventory() {
    let runtime = TempDir::new();
    let config = managed_config(&runtime);
    let socket_path = config.runtime_dir.join("reconciler.sock");
    let (shutdown, daemon) = start_managed_daemon(config);

    wait_for_socket(&socket_path).await;
    assert!(
        transact_publisher(
            &socket_path,
            publisher(PublisherKind::Hello, 1, serde_json::json!({}))
        )
        .ok
    );

    tokio::time::sleep(Duration::from_millis(2_250)).await;
    let reconnect = transact_publisher(
        &socket_path,
        publisher(PublisherKind::Hello, 2, serde_json::json!({})),
    );
    assert!(reconnect.ok);
    assert!(inventory_requested(&reconnect));
    let repeated_delivery = transact_publisher(
        &socket_path,
        publisher(
            PublisherKind::Event,
            3,
            serde_json::json!({"name": "session.status", "session_id": "ses-root"}),
        ),
    );
    assert!(repeated_delivery.ok);
    assert!(inventory_requested(&repeated_delivery));

    assert!(
        transact_publisher(
            &socket_path,
            publisher(
                PublisherKind::Inventory,
                4,
                serde_json::json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            ),
        )
        .ok
    );
    tokio::time::sleep(Duration::from_millis(50)).await;

    let cleared = transact_publisher(
        &socket_path,
        publisher(
            PublisherKind::Event,
            5,
            serde_json::json!({"name": "session.status", "session_id": "ses-root"}),
        ),
    );
    assert!(cleared.ok);
    assert!(!inventory_requested(&cleared));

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
            Command::Publisher(publisher(PublisherKind::Hello, 1, serde_json::json!({}))),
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
                PublisherKind::Inventory,
                2,
                serde_json::json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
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
async fn scheduled_liveness_promotes_a_pending_hello_only_after_a_live_collector_result() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, serde_json::json!({}))),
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
                PublisherKind::Inventory,
                2,
                serde_json::json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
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

#[tokio::test]
async fn inventory_due_is_dispatched_as_a_complete_inventory_request_for_each_active_publisher() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, serde_json::json!({}))),
            Timestamp {
                monotonic_seconds: 0,
                unix_ms: 0,
            },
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
    let requests = RecordingInventoryRequester::default();

    reconcile_due(
        &mut actor,
        LiveLiveness,
        &requests,
        ReconciliationRequest {
            full: false,
            inventory: true,
            liveness: false,
        },
        Timestamp {
            monotonic_seconds: 2,
            unix_ms: 2_000,
        },
    )
    .await
    .unwrap();

    assert_eq!(actor.inventory_requests().len(), 1);
    let dispatched = requests.0.lock().unwrap();
    assert_eq!(dispatched.len(), 1);
    assert_eq!(dispatched[0].binding, binding());
}

#[tokio::test]
async fn overdue_full_reconciliation_validates_pending_associations_and_requests_inventory() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, serde_json::json!({}))),
            Timestamp {
                monotonic_seconds: 0,
                unix_ms: 0,
            },
        )
        .unwrap();
    let requests = RecordingInventoryRequester::default();

    reconcile_due(
        &mut actor,
        LiveLiveness,
        &requests,
        ReconciliationRequest {
            full: true,
            inventory: true,
            liveness: true,
        },
        Timestamp {
            monotonic_seconds: 5,
            unix_ms: 5_000,
        },
    )
    .await
    .unwrap();

    assert_eq!(actor.active_bindings(), vec![binding()]);
    assert_eq!(requests.0.lock().unwrap().len(), 1);
    assert_eq!(actor.inventory_requests().len(), 1);
}
