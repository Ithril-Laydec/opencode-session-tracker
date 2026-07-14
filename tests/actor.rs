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
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status": "idle"}),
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

fn event(
    sequence: u64,
    name: &str,
    session_id: &str,
    payload: serde_json::Value,
) -> PublisherEnvelope {
    publisher(
        PublisherKind::Event,
        sequence,
        json!({"name": name, "session_id": session_id, "payload": payload}),
    )
}

fn activate_actor() -> Actor {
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
}

#[test]
fn event_reducer_keeps_distinct_pending_request_ids_until_each_is_resolved() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.created",
                "ses-root",
                json!({"title": "Root", "project": "/project", "parentID": null}),
            )),
            time(2),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                3,
                "permission.asked",
                "ses-root",
                json!({"requestID": "permission-a"}),
            )),
            time(3),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                4,
                "permission.v2.asked",
                "ses-root",
                json!({"requestID": "permission-b"}),
            )),
            time(4),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                5,
                "question.asked",
                "ses-root",
                json!({"requestID": "question-a"}),
            )),
            time(5),
        )
        .unwrap();

    assert_eq!(
        actor.projection(time(5)).unwrap().slots["3"].color,
        Color::Permission
    );

    actor
        .handle(
            Command::Publisher(event(
                6,
                "permission.replied",
                "ses-root",
                json!({"requestID": "permission-a"}),
            )),
            time(6),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(6)).unwrap().slots["3"].color,
        Color::Permission
    );
    actor
        .handle(
            Command::Publisher(event(
                7,
                "permission.v2.replied",
                "ses-root",
                json!({"requestID": "permission-b"}),
            )),
            time(7),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(7)).unwrap().slots["3"].color,
        Color::Permission
    );
    actor
        .handle(
            Command::Publisher(event(
                8,
                "question.replied",
                "ses-root",
                json!({"requestID": "question-a"}),
            )),
            time(8),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(8)).unwrap().slots["3"].color,
        Color::Unknown
    );
    actor
        .handle(
            Command::Publisher(event(
                9,
                "question.rejected",
                "ses-root",
                json!({"requestID": "question-b"}),
            )),
            time(9),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                10,
                "question.v2.asked",
                "ses-root",
                json!({"requestID": "question-c"}),
            )),
            time(10),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                11,
                "question.v2.replied",
                "ses-root",
                json!({"requestID": "question-c"}),
            )),
            time(11),
        )
        .unwrap();
}

#[test]
fn request_event_matrix_uses_each_legacy_v2_name_and_request_id_alias() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
            time(2),
        )
        .unwrap();
    let matrix = [
        (
            "permission.asked",
            "permission.replied",
            "requestID",
            "permission-legacy",
        ),
        (
            "permission.v2.asked",
            "permission.v2.replied",
            "requestId",
            "permission-v2",
        ),
        (
            "question.asked",
            "question.replied",
            "request_id",
            "question-legacy",
        ),
        (
            "question.v2.asked",
            "question.v2.replied",
            "id",
            "question-v2",
        ),
    ];
    let mut sequence = 3;
    for (ask, _reply, alias, request_id) in matrix {
        let mut properties = serde_json::Map::new();
        properties.insert(alias.into(), json!(request_id));
        actor
            .handle(
                Command::Publisher(event(sequence, ask, "ses-root", properties.into())),
                time(sequence),
            )
            .unwrap();
        sequence += 1;
    }
    assert_eq!(
        actor.projection(time(sequence)).unwrap().slots["3"].color,
        Color::Permission
    );

    actor
        .handle(
            Command::Publisher(event(
                sequence,
                "permission.replied",
                "ses-root",
                json!({"requestID":"permission-legacy"}),
            )),
            time(sequence),
        )
        .unwrap();
    sequence += 1;
    assert_eq!(
        actor.projection(time(sequence)).unwrap().slots["3"].color,
        Color::Permission
    );
    actor
        .handle(
            Command::Publisher(event(
                sequence,
                "permission.v2.replied",
                "ses-root",
                json!({"requestId":"permission-v2"}),
            )),
            time(sequence),
        )
        .unwrap();
    sequence += 1;
    actor
        .handle(
            Command::Publisher(event(
                sequence,
                "question.replied",
                "ses-root",
                json!({"request_id":"question-legacy"}),
            )),
            time(sequence),
        )
        .unwrap();
    sequence += 1;
    actor
        .handle(
            Command::Publisher(event(
                sequence,
                "question.v2.replied",
                "ses-root",
                json!({"id":"question-v2"}),
            )),
            time(sequence),
        )
        .unwrap();
    sequence += 1;
    actor
        .handle(
            Command::Publisher(event(
                sequence,
                "question.rejected",
                "ses-root",
                json!({"requestID":"never-pending"}),
            )),
            time(sequence),
        )
        .unwrap();
    sequence += 1;
    actor
        .handle(
            Command::Publisher(event(
                sequence,
                "question.v2.rejected",
                "ses-root",
                json!({"id":"never-pending-v2"}),
            )),
            time(sequence),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(sequence)).unwrap().slots["3"].color,
        Color::Busy
    );
}

#[test]
fn event_reducer_projects_pending_descendants_and_status_changes_for_the_root() {
    let mut actor = activate_actor();
    for (sequence, name, session_id, payload) in [
        (2, "session.created", "ses-root", json!({"parentID": null})),
        (
            3,
            "session.created",
            "ses-child",
            json!({"parentID": "ses-root"}),
        ),
        (4, "session.status", "ses-root", json!({"status": "busy"})),
        (
            5,
            "question.v2.asked",
            "ses-child",
            json!({"requestId": "question-child"}),
        ),
    ] {
        actor
            .handle(
                Command::Publisher(event(sequence, name, session_id, payload)),
                time(sequence),
            )
            .unwrap();
    }
    assert_eq!(
        actor.projection(time(5)).unwrap().slots["3"].color,
        Color::Permission
    );

    actor
        .handle(
            Command::Publisher(event(
                6,
                "question.v2.rejected",
                "ses-child",
                json!({"requestId": "question-child"}),
            )),
            time(6),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(6)).unwrap().slots["3"].color,
        Color::Busy
    );
}

#[test]
fn event_reducer_rejects_duplicate_and_stale_sequences_without_mutating_materialized_state() {
    let mut actor = activate_actor();
    let first = event(2, "session.status", "ses-root", json!({"status": "busy"}));
    actor
        .handle(Command::Publisher(first.clone()), time(2))
        .unwrap();
    assert!(matches!(
        actor.handle(Command::Publisher(first), time(3)),
        Err(session_reconciler::actor::ActorError::StaleSource)
    ));
    assert_eq!(
        actor.projection(time(3)).unwrap().slots["3"].color,
        Color::Busy
    );
}

#[test]
fn event_reducer_accepts_child_first_and_later_reconnects_it_to_a_root() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "question.asked",
                "ses-child",
                json!({"requestID": "child-question"}),
            )),
            time(2),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(2)).unwrap().slots["3"].color,
        Color::Unknown
    );
    actor
        .handle(
            Command::Publisher(event(
                3,
                "session.created",
                "ses-child",
                json!({"parentID": "ses-root"}),
            )),
            time(3),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                4,
                "session.created",
                "ses-root",
                json!({"parentID": null}),
            )),
            time(4),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(4)).unwrap().slots["3"].color,
        Color::Permission
    );
    actor
        .handle(
            Command::Publisher(event(5, "session.deleted", "ses-root", json!({}))),
            time(5),
        )
        .unwrap();
    assert!(actor.projection(time(5)).unwrap().slots.is_empty());
}

#[test]
fn deleting_a_cyclic_subtree_terminates_and_preserves_unrelated_descendants() {
    let mut actor = activate_actor();
    for (sequence, session_id, payload) in [(2, "ses-root", json!({"status": "busy"}))] {
        actor
            .handle(
                Command::Publisher(event(sequence, "session.status", session_id, payload)),
                time(sequence),
            )
            .unwrap();
    }
    actor
        .handle(
            Command::Publisher(event(
                3,
                "session.created",
                "ses-a",
                json!({"parentID":"ses-b"}),
            )),
            time(3),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                4,
                "session.created",
                "ses-b",
                json!({"parentID":"ses-a"}),
            )),
            time(4),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                5,
                "session.created",
                "ses-c",
                json!({"parentID":"ses-root"}),
            )),
            time(5),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                6,
                "question.asked",
                "ses-c",
                json!({"requestID":"c-question"}),
            )),
            time(6),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(7, "session.deleted", "ses-a", json!({}))),
            time(7),
        )
        .unwrap();

    assert_eq!(
        actor.projection(time(7)).unwrap().slots["3"].color,
        Color::Permission
    );
}

#[test]
fn event_projection_reloads_only_the_affected_root_and_keeps_unrelated_slots() {
    let mut actor = activate_actor();
    let mut other_hello = publisher(PublisherKind::Hello, 10, json!({}));
    other_hello.session_id = "ses-other".into();
    other_hello.opencode.pid = 11;
    other_hello.opencode.starttime_ticks = 101;
    other_hello.kitty.as_mut().unwrap().pid = 21;
    other_hello.kitty.as_mut().unwrap().starttime_ticks = 201;
    actor
        .handle(Command::Publisher(other_hello), time(1))
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: BindingId::new(
                    "ses-other",
                    ProcessIdentity::new(BOOT_ID, 11, 101),
                    ProcessIdentity::new(BOOT_ID, 21, 201),
                ),
                outcome: CollectorOutcome::Live(Location::new(4, "DP-1")),
            },
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
            time(2),
        )
        .unwrap();
    let mut other_event = publisher(
        PublisherKind::Event,
        3,
        json!({"name":"session.status","session_id":"ses-other","payload":{"status":"idle"}}),
    );
    other_event.session_id = "ses-other".into();
    other_event.opencode.pid = 11;
    other_event.opencode.starttime_ticks = 101;
    other_event.kitty.as_mut().unwrap().pid = 21;
    other_event.kitty.as_mut().unwrap().starttime_ticks = 201;
    actor
        .handle(Command::Publisher(other_event), time(3))
        .unwrap();
    assert_eq!(actor.projection(time(3)).unwrap().slots.len(), 2);
    actor.take_projection_trace();

    actor
        .handle(
            Command::Publisher(event(
                4,
                "session.status",
                "ses-root",
                json!({"status":"idle"}),
            )),
            time(4),
        )
        .unwrap();
    let snapshot = actor.projection(time(4)).unwrap();
    assert_eq!(snapshot.slots["3"].color, Color::Idle);
    assert_eq!(snapshot.slots["4"].color, Color::Idle);
    assert_eq!(actor.take_projection_trace(), vec!["ses-root".to_owned()]);
}

#[test]
fn parent_movement_recomputes_both_old_and_new_roots() {
    let mut actor = activate_actor();
    let mut other_hello = publisher(PublisherKind::Hello, 10, json!({}));
    other_hello.session_id = "ses-other".into();
    other_hello.opencode.pid = 11;
    other_hello.opencode.starttime_ticks = 101;
    other_hello.kitty.as_mut().unwrap().pid = 21;
    other_hello.kitty.as_mut().unwrap().starttime_ticks = 201;
    actor
        .handle(Command::Publisher(other_hello), time(1))
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: BindingId::new(
                    "ses-other",
                    ProcessIdentity::new(BOOT_ID, 11, 101),
                    ProcessIdentity::new(BOOT_ID, 21, 201),
                ),
                outcome: CollectorOutcome::Live(Location::new(4, "DP-1")),
            },
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status":"idle"}),
            )),
            time(2),
        )
        .unwrap();
    let mut other_status = publisher(
        PublisherKind::Event,
        3,
        json!({"name":"session.status","session_id":"ses-other","payload":{"status":"idle"}}),
    );
    other_status.session_id = "ses-other".into();
    other_status.opencode.pid = 11;
    other_status.opencode.starttime_ticks = 101;
    other_status.kitty.as_mut().unwrap().pid = 21;
    other_status.kitty.as_mut().unwrap().starttime_ticks = 201;
    actor
        .handle(Command::Publisher(other_status), time(3))
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                4,
                "session.created",
                "ses-child",
                json!({"parentID":"ses-root"}),
            )),
            time(4),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                5,
                "question.asked",
                "ses-child",
                json!({"requestID":"move-question"}),
            )),
            time(5),
        )
        .unwrap();
    actor.projection(time(5)).unwrap();
    actor.take_projection_trace();
    actor
        .handle(
            Command::Publisher(event(
                6,
                "session.updated",
                "ses-child",
                json!({"parentID":"ses-other"}),
            )),
            time(6),
        )
        .unwrap();
    let snapshot = actor.projection(time(6)).unwrap();
    assert_eq!(snapshot.slots["3"].color, Color::Idle);
    assert_eq!(snapshot.slots["4"].color, Color::Permission);
    assert_eq!(
        actor.take_projection_trace(),
        vec!["ses-root".to_owned(), "ses-other".to_owned()]
    );
}

#[test]
fn malformed_event_does_not_advance_sequence_or_partially_mutate_state() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status": "busy"}),
            )),
            time(2),
        )
        .unwrap();
    let before = actor.projection(time(2)).unwrap();
    for payload in [
        json!({}),
        json!({"status": null}),
        json!({"status": 42}),
        json!({"status": "unknown"}),
        json!({"status": []}),
        json!({"status": {}}),
        json!([]),
    ] {
        assert!(matches!(
            actor.handle(
                Command::Publisher(event(3, "session.status", "ses-root", payload)),
                time(3),
            ),
            Err(session_reconciler::actor::ActorError::InvalidMessage(_))
        ));
        assert_eq!(actor.projection(time(3)).unwrap().slots, before.slots);
        assert_eq!(actor.persisted_revision().unwrap(), before.revision);
    }
    actor
        .handle(
            Command::Publisher(event(
                3,
                "session.status",
                "ses-root",
                json!({"status": "idle"}),
            )),
            time(4),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(4)).unwrap().slots["3"].color,
        Color::Idle
    );
}

#[test]
fn failed_event_commit_leaves_sequence_and_projection_retryable() {
    let mut actor = activate_actor();
    actor.fail_next_event_reduction();
    assert!(matches!(
        actor.handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status":"busy"})
            )),
            time(2),
        ),
        Err(session_reconciler::actor::ActorError::Store(_))
    ));
    assert!(actor.projection(time(2)).unwrap().slots.is_empty());
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
            time(3),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(3)).unwrap().slots["3"].color,
        Color::Busy
    );
}

#[test]
fn event_source_rejects_old_inventory_without_replacing_event_semantics() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status": "busy"}),
            )),
            time(2),
        )
        .unwrap();
    assert!(matches!(
        actor.handle(
            Command::Publisher(publisher(
                PublisherKind::Inventory,
                3,
                json!({"sessions": [{"id": "ses-root", "parent_id": null, "status": "idle"}], "pending_permissions": [], "pending_questions": []}),
            )),
            time(3),
        ),
        Err(session_reconciler::actor::ActorError::StaleSource)
    ));
    assert_eq!(
        actor.projection(time(3)).unwrap().slots["3"].color,
        Color::Busy
    );
}

#[test]
fn clean_goodbye_deactivates_event_source_immediately() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status": "busy"}),
            )),
            time(2),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Goodbye,
                3,
                json!({"disable_restore": true}),
            )),
            time(3),
        )
        .unwrap();
    assert!(actor.active_bindings().is_empty());
    assert!(actor.projection(time(3)).unwrap().slots.is_empty());
}

#[test]
fn restart_keeps_persisted_event_facts_hidden_until_a_new_event_arrives() {
    let path = database_path("event-restart");
    {
        let mut actor = Actor::new(Store::open(&path, 0).unwrap(), "generation-a");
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
                Command::Publisher(event(
                    2,
                    "session.status",
                    "ses-root",
                    json!({"status": "busy"}),
                )),
                time(2),
            )
            .unwrap();
    }
    let mut actor = Actor::restore(Store::open(&path, 3_000).unwrap(), "generation-b").unwrap();
    assert!(actor.projection(time(3)).unwrap().slots.is_empty());
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 3, json!({}))),
            time(4),
        )
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: binding(),
                outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
            },
            time(5),
        )
        .unwrap();
    assert!(actor.projection(time(5)).unwrap().slots.is_empty());
    actor
        .handle(
            Command::Publisher(event(
                4,
                "session.status",
                "ses-root",
                json!({"status": "busy"}),
            )),
            time(6),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(6)).unwrap().slots["3"].color,
        Color::Busy
    );
    fs::remove_file(path).unwrap();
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
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status": "idle"}),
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
            Command::Publisher(event(
                3,
                "session.status",
                "ses-root",
                json!({"status": "idle"}),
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
fn accepted_event_metadata_and_validated_location_are_durable_for_daemon_queries() {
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
            Command::Publisher(event(
                2,
                "session.created",
                "ses-root",
                json!({
                    "parentID": null, "title": "Root title", "project": "/project",
                    "cwd": "/project", "branch": "main"
                }),
            )),
            time(1),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                3,
                "session.status",
                "ses-root",
                json!({"status": "idle"}),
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
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status": "busy"}),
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
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status": "busy"}),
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
