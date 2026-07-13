use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use session_reconciler::{
    actor::{Actor, Command, Timestamp},
    config::{Config, Schedule},
    service::{
        command_channel, run_daemon_until_shutdown, run_until_shutdown, Clock, QueueResult,
        ReconciliationSchedule, ACTOR_QUEUE_CAPACITY,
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
