use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use serde_json::json;
use session_reconciler::{
    actor::{Actor, Command, Timestamp},
    collectors::CollectorOutcome,
    domain::{BindingId, Color, Location, ProcessIdentity},
    ipc::{ProcessDto, PublisherEnvelope, PublisherIdentity, PublisherKind},
    rpc::EffectiveState,
    snapshot::Slot,
    store::Store,
};

const REQUEST_ID: &str = "550e8400-e29b-41d4-a716-446655440000";
const PUBLISHER_ID: &str = "550e8400-e29b-41d4-a716-446655440001";
const PUBLISHER_GENERATION: &str = "550e8400-e29b-41d4-a716-446655440002";
const BOOT_ID: &str = "550e8400-e29b-41d4-a716-446655440003";

static NEXT_DB: AtomicUsize = AtomicUsize::new(0);

fn time(monotonic_seconds: u64) -> Timestamp {
    Timestamp {
        monotonic_seconds,
        unix_ms: monotonic_seconds as i64 * 1_000,
    }
}

fn binding() -> BindingId {
    BindingId::new(
        "ses-root",
        ProcessIdentity::new(BOOT_ID, 10, 100),
        ProcessIdentity::new(BOOT_ID, 20, 200),
    )
}

fn database_path(name: &str) -> PathBuf {
    let number = NEXT_DB.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "session-reconciler-actor-{name}-{}-{number}.db",
        std::process::id()
    ))
}

fn persist_active_binding(path: &PathBuf) {
    let mut actor = Actor::new(Store::open(path, 0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
            },
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                2,
                json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(1),
        )
        .unwrap();
}

fn publisher(kind: PublisherKind, sequence: u64, payload: serde_json::Value) -> PublisherEnvelope {
    PublisherEnvelope {
        version: 1,
        kind,
        request_id: REQUEST_ID.into(),
        publisher: PublisherIdentity {
            id: PUBLISHER_ID.into(),
            generation: PUBLISHER_GENERATION.into(),
            seq: sequence,
        },
        opencode: ProcessDto {
            boot_id: BOOT_ID.into(),
            pid: 10,
            starttime_ticks: 100,
        },
        kitty: Some(ProcessDto {
            boot_id: BOOT_ID.into(),
            pid: 20,
            starttime_ticks: 200,
        }),
        session_id: "ses-root".into(),
        profile: "personal".into(),
        cwd: "/project".into(),
        payload,
    }
}

#[test]
fn reducer_projects_a_validated_inventory_at_its_live_logical_slot() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");

    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(13, "DP-1")),
            },
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                2,
                json!({
                    "sessions": [{"id":"ses-root","parent_id":null,"status":"idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(1),
        )
        .unwrap();

    assert_eq!(
        actor.projection(time(1)).unwrap().slots,
        std::collections::BTreeMap::from([(
            "3".into(),
            Slot {
                color: Color::Idle,
                degraded: false,
            },
        )])
    );
}

#[test]
fn hello_is_not_active_or_projectable_until_a_collector_validates_its_binding() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");

    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();

    assert!(actor.active_bindings().is_empty());
    assert!(actor.projection(time(0)).unwrap().slots.is_empty());
}

#[test]
fn absent_or_transient_association_validation_keeps_publisher_semantics_hidden() {
    for outcome in [CollectorOutcome::Absent, CollectorOutcome::TransientError] {
        let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
        actor
            .handle(
                Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
                time(0),
            )
            .unwrap();
        actor
            .handle(
                Command::Liveness {
                    binding: binding(),
                    outcome,
                },
                time(1),
            )
            .unwrap();

        let result = actor.handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                2,
                json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(1),
        );

        assert!(matches!(
            result,
            Err(session_reconciler::actor::ActorError::StaleSource)
        ));
        assert!(actor.active_bindings().is_empty());
        assert!(actor.projection(time(1)).unwrap().slots.is_empty());
    }
}

#[test]
fn inventory_due_tracks_a_pending_complete_inventory_without_fabricating_semantics() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
            },
            time(1),
        )
        .unwrap();

    actor.handle(Command::InventoryDue, time(2)).unwrap();

    assert_eq!(actor.inventory_requests().len(), 1);
    assert_eq!(
        actor.projection(time(6)).unwrap().slots,
        std::collections::BTreeMap::from([(
            "3".into(),
            Slot {
                color: Color::Unknown,
                degraded: true,
            },
        )])
    );

    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                2,
                json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(7),
        )
        .unwrap();

    assert!(actor.inventory_requests().is_empty());
    assert_eq!(
        actor.projection(time(7)).unwrap().slots,
        std::collections::BTreeMap::from([(
            "3".into(),
            Slot {
                color: Color::Idle,
                degraded: false,
            },
        )])
    );
}

#[test]
fn restart_revalidates_the_durable_association_before_rebuilding_its_projection() {
    let path = database_path("restart-valid");
    persist_active_binding(&path);

    let mut restarted = Actor::restore(Store::open(&path, 2_000).unwrap(), "generation-b").unwrap();

    assert!(restarted.active_bindings().is_empty());
    assert!(restarted.projection(time(2)).unwrap().slots.is_empty());
    restarted
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
            },
            time(2),
        )
        .unwrap();
    restarted
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                3,
                json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(2),
        )
        .unwrap();

    assert_eq!(
        restarted.projection(time(2)).unwrap().slots,
        std::collections::BTreeMap::from([(
            "3".into(),
            Slot {
                color: Color::Idle,
                degraded: false,
            },
        )])
    );
    drop(restarted);
    fs::remove_file(path).unwrap();
}

#[test]
fn restart_marks_a_definitively_missing_durable_association_dead_without_projecting_it() {
    let path = database_path("restart-absent");
    persist_active_binding(&path);
    let mut restarted = Actor::restore(Store::open(&path, 2_000).unwrap(), "generation-b").unwrap();

    restarted
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Absent,
            },
            time(2),
        )
        .unwrap();

    assert!(restarted.active_bindings().is_empty());
    assert!(restarted.projection(time(2)).unwrap().slots.is_empty());
    drop(restarted);
    assert!(Store::open(&path, 2_000)
        .unwrap()
        .active_associations()
        .unwrap()
        .is_empty());
    fs::remove_file(path).unwrap();
}

#[test]
fn reducer_keeps_a_live_slot_but_marks_it_degraded_after_five_seconds() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");

    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
            },
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                2,
                json!({
                    "sessions": [{"id":"ses-root","parent_id":null,"status":"idle"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(1),
        )
        .unwrap();

    assert_eq!(
        actor.projection(time(6)).unwrap().slots,
        std::collections::BTreeMap::from([(
            "3".into(),
            Slot {
                color: Color::Idle,
                degraded: true,
            },
        )])
    );
}

#[test]
fn accepted_inventory_and_validated_location_are_durable_for_daemon_queries() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(13, "DP-1")),
            },
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                2,
                json!({
                    "sessions": [{
                        "id": "ses-root",
                        "parent_id": null,
                        "status": "idle",
                        "title": "Root title",
                        "project": "/project",
                        "cwd": "/project",
                        "branch": "main",
                        "cost": 1.25,
                    }],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(1),
        )
        .unwrap();

    let rows = actor.list_priority(None, None).unwrap();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session_id, "ses-root");
    assert_eq!(rows[0].title, "Root title");
    assert_eq!(rows[0].workspace, Some(13));
    assert_eq!(rows[0].effective_state, Some(EffectiveState::Idle));
}

#[test]
fn definitive_liveness_loss_removes_the_durable_live_query_row_and_projection() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
            },
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                2,
                json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "busy"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Absent,
            },
            time(2),
        )
        .unwrap();

    assert!(actor.list_priority(None, None).unwrap().is_empty());
    assert!(actor.projection(time(2)).unwrap().slots.is_empty());
}

#[test]
fn projection_revision_changes_only_for_material_slots_and_survives_timestamp_only_publications() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
            },
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                2,
                json!({
                    "sessions": [{"id": "ses-root", "parent_id": null, "status": "busy"}],
                    "pending_permissions": [],
                    "pending_questions": [],
                }),
            )),
            time(1),
        )
        .unwrap();

    let first = actor.projection(time(1)).unwrap();
    let timestamp_only = actor.projection(time(2)).unwrap();
    actor.handle(Command::Tick, time(31)).unwrap();
    let removed = actor.projection(time(31)).unwrap();

    assert_eq!(first.revision, 1);
    assert_eq!(timestamp_only.revision, 1);
    assert_eq!(timestamp_only.generated_at_unix_ms, 2_000);
    assert_eq!(removed.revision, 2);
    assert!(removed.slots.is_empty());
    assert_eq!(actor.persisted_revision().unwrap(), 2);
}
