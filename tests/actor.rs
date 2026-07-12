use serde_json::json;
use session_reconciler::{
    actor::{Actor, Command, Timestamp},
    collectors::CollectorOutcome,
    domain::{BindingId, Color, Location, ProcessIdentity},
    ipc::{ProcessDto, PublisherEnvelope, PublisherIdentity, PublisherKind},
    snapshot::Slot,
    store::Store,
};

const REQUEST_ID: &str = "550e8400-e29b-41d4-a716-446655440000";
const PUBLISHER_ID: &str = "550e8400-e29b-41d4-a716-446655440001";
const PUBLISHER_GENERATION: &str = "550e8400-e29b-41d4-a716-446655440002";
const BOOT_ID: &str = "550e8400-e29b-41d4-a716-446655440003";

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
        actor.projection(time(1)).slots,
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
        actor.projection(time(6)).slots,
        std::collections::BTreeMap::from([(
            "3".into(),
            Slot {
                color: Color::Idle,
                degraded: true,
            },
        )])
    );
}
