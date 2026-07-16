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
            Command::Publisher(event(
                1,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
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

#[allow(clippy::too_many_arguments)]
fn publisher_variant(
    kind: PublisherKind,
    sequence: u64,
    payload: serde_json::Value,
    publisher_id: &str,
    generation: &str,
    session_id: &str,
    opencode_pid: u32,
    opencode_starttime: u64,
    kitty_pid: u32,
    kitty_starttime: u64,
) -> PublisherEnvelope {
    let mut message = publisher(kind, sequence, payload);
    message.publisher.id = publisher_id.into();
    message.publisher.generation = generation.into();
    message.session_id = session_id.into();
    message.opencode.pid = opencode_pid;
    message.opencode.starttime_ticks = opencode_starttime;
    message.kitty.as_mut().unwrap().pid = kitty_pid;
    message.kitty.as_mut().unwrap().starttime_ticks = kitty_starttime;
    message
}

fn event(
    sequence: u64,
    name: &str,
    session_id: &str,
    payload: serde_json::Value,
) -> PublisherEnvelope {
    let payload = if name == "session.status" {
        match payload.get("status").and_then(|value| value.as_str()) {
            Some(status) => json!({"status": {"type": status}}),
            None => payload,
        }
    } else {
        payload
    };
    publisher(
        PublisherKind::Event,
        sequence,
        json!({"name": name, "session_id": session_id, "payload": payload}),
    )
}

fn permission_payload(id: &str, session_id: &str) -> serde_json::Value {
    json!({
        "id": id,
        "sessionID": session_id,
        "permission": "external_directory",
        "patterns": ["/project/*"],
        "metadata": {},
        "always": []
    })
}

fn session_payload(session_id: &str, parent_id: Option<&str>) -> serde_json::Value {
    json!({
        "info": {
            "id": session_id,
            "projectID": "project-1",
            "directory": "/project",
            "parentID": parent_id,
            "title": session_id,
            "version": "1.18.1",
            "time": {"created": 1, "updated": 1}
        }
    })
}

fn activate_actor() -> Actor {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(event(
                1,
                "session.created",
                "ses-root",
                session_payload("ses-root", None),
            )),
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
fn actual_permission_asked_creates_pending_request_and_permission_reply_resolves_it() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "permission.asked",
                "ses-root",
                json!({
                    "id": "per_actual",
                     "sessionID": "ses-root",
                     "permission": "file.write",
                     "patterns": ["/project/file"],
                     "metadata": {"path": "/project/file"},
                     "always": []
                }),
            )),
            time(2),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(2)).unwrap().slots["3"].color,
        Color::Permission
    );

    actor
        .handle(
            Command::Publisher(event(
                3,
                "permission.replied",
                "ses-root",
                json!({
                    "sessionID": "ses-root",
                    "requestID": "per_actual",
                    "reply": "once"
                }),
            )),
            time(3),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(3)).unwrap().slots["3"].color,
        Color::Unknown
    );
}

#[test]
fn actual_question_lifecycle_tracks_only_matching_request_ids() {
    let mut actor = activate_actor();
    let asked = json!({
        "id": "que-actual",
        "sessionID": "ses-root",
        "questions": [{
            "question": "Continue?",
            "header": "Continue",
            "options": [{"label": "Yes", "description": "Continue"}]
        }]
    });
    actor
        .handle(
            Command::Publisher(event(2, "question.asked", "ses-root", asked)),
            time(2),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(2)).unwrap().slots["3"].color,
        Color::Permission
    );

    actor
        .handle(
            Command::Publisher(event(
                3,
                "question.replied",
                "ses-root",
                json!({"sessionID":"ses-root","requestID":"que-other","answers":[["No"]]}),
            )),
            time(3),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(3)).unwrap().slots["3"].color,
        Color::Permission
    );

    actor
        .handle(
            Command::Publisher(event(
                4,
                "question.rejected",
                "ses-root",
                json!({"sessionID":"ses-root","requestID":"que-actual"}),
            )),
            time(4),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(4)).unwrap().slots["3"].color,
        Color::Unknown
    );
}

#[test]
fn malformed_question_event_is_atomic_and_same_sequence_can_retry() {
    let mut actor = activate_actor();
    let malformed = json!({"id":"que-bad","sessionID":"ses-root","questions":"wrong"});
    assert!(matches!(
        actor.handle(
            Command::Publisher(event(2, "question.asked", "ses-root", malformed)),
            time(2)
        ),
        Err(session_reconciler::actor::ActorError::InvalidMessage(_))
    ));
    let valid = json!({"id":"que-good","sessionID":"ses-root","questions":[]});
    actor
        .handle(
            Command::Publisher(event(2, "question.asked", "ses-root", valid)),
            time(2),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(2)).unwrap().slots["3"].color,
        Color::Permission
    );
}

#[test]
fn session_status_requires_the_1_18_nested_status_type_and_is_retryable() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status":{"type":"busy"}}),
            )),
            time(2),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                3,
                "session.status",
                "ses-root",
                json!({"status":{"type":"retry","attempt":1,"message":"retrying","next":2}}),
            )),
            time(3),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                4,
                "session.status",
                "ses-root",
                json!({"status":{"type":"idle"}}),
            )),
            time(4),
        )
        .unwrap();
    for payload in [
        json!({}),
        json!({"status":null}),
        json!({"status":{"type":null}}),
        json!({"status":{"type":"unknown"}}),
    ] {
        assert!(matches!(
            actor.handle(
                Command::Publisher(event(5, "session.status", "ses-root", payload)),
                time(5)
            ),
            Err(session_reconciler::actor::ActorError::InvalidMessage(_))
        ));
    }
    actor
        .handle(
            Command::Publisher(event(
                5,
                "session.status",
                "ses-root",
                json!({"status":{"type":"busy"}}),
            )),
            time(5),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(5)).unwrap().slots["3"].color,
        Color::Busy
    );
}

#[test]
fn malformed_permission_asked_is_atomic_and_same_sequence_can_retry() {
    let mut actor = activate_actor();
    let valid = json!({
        "id": "per_actual",
        "sessionID": "ses-root",
        "permission": "file.write",
        "patterns": ["/project/file"],
        "metadata": {"path": "/project/file"},
        "always": []
    });
    for payload in [
        json!({}),
        json!({"id": null}),
        json!({"id": "per_actual", "sessionID": "ses-root"}),
        {
            let mut value = valid.clone();
            value["metadata"] = json!("wrong");
            value
        },
        json!({"id":"per_actual","sessionID":"ses-root","permission":"file.write","patterns":{},"metadata":{},"always":[]}),
    ] {
        assert!(matches!(
            actor.handle(
                Command::Publisher(event(2, "permission.asked", "ses-root", payload)),
                time(2),
            ),
            Err(session_reconciler::actor::ActorError::InvalidMessage(_))
        ));
        assert_eq!(
            actor.projection(time(2)).unwrap().slots["3"].color,
            Color::Unknown
        );
    }

    actor
        .handle(
            Command::Publisher(event(2, "permission.asked", "ses-root", valid)),
            time(2),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(2)).unwrap().slots["3"].color,
        Color::Permission
    );
}

#[test]
fn malformed_permission_reply_is_atomic_and_exact_matching_is_required() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "permission.asked",
                "ses-root",
                permission_payload("per_strict", "ses-root"),
            )),
            time(2),
        )
        .unwrap();
    for payload in [
        json!({"sessionID":"ses-other","requestID":"per_strict","reply":"once"}),
        json!({"sessionID":"ses-root","requestID":"per_strict","reply":"unknown"}),
    ] {
        assert!(matches!(
            actor.handle(
                Command::Publisher(event(3, "permission.replied", "ses-root", payload)),
                time(3)
            ),
            Err(session_reconciler::actor::ActorError::InvalidMessage(_))
        ));
    }
    actor
        .handle(
            Command::Publisher(event(
                3,
                "permission.replied",
                "ses-root",
                json!({"sessionID":"ses-root","requestID":"per_strict","reply":"once"}),
            )),
            time(3),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(3)).unwrap().slots["3"].color,
        Color::Unknown
    );
}

#[test]
fn first_event_materializes_before_liveness_without_projecting() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(event(
                1,
                "session.status",
                "ses-root",
                json!({"status": "busy"}),
            )),
            time(1),
        )
        .unwrap();
    assert!(actor.projection(time(1)).unwrap().slots.is_empty());
}

#[test]
fn obsolete_hello_is_inert_and_cannot_create_liveness_authority() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(publisher(PublisherKind::Hello, 1, json!({}))),
            time(0),
        )
        .unwrap();
    assert!(actor.liveness_candidates().is_empty());
    assert!(actor.active_bindings().is_empty());
}

#[test]
fn event_reducer_projects_pending_descendants_and_status_changes_for_the_root() {
    let mut actor = activate_actor();
    for (sequence, name, session_id, payload) in [
        (
            2,
            "session.created",
            "ses-root",
            session_payload("ses-root", None),
        ),
        (
            3,
            "session.created",
            "ses-child",
            session_payload("ses-child", Some("ses-root")),
        ),
        (4, "session.status", "ses-root", json!({"status": "busy"})),
        (
            5,
            "permission.asked",
            "ses-child",
            permission_payload("per_child", "ses-child"),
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
                "permission.replied",
                "ses-child",
                json!({"sessionID":"ses-child","requestID":"per_child","reply":"reject"}),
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
fn event_reducer_keeps_source_high_water_independent_across_gaps_and_generations() {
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
    assert!(matches!(
        actor.handle(
            Command::Publisher(event(
                3,
                "session.status",
                "ses-root",
                json!({"status":"busy"})
            )),
            time(5),
        ),
        Err(session_reconciler::actor::ActorError::StaleSource)
    ));
    assert!(matches!(
        actor.handle(
            Command::Publisher(event(
                4,
                "session.status",
                "ses-root",
                json!({"status":"busy"})
            )),
            time(6),
        ),
        Err(session_reconciler::actor::ActorError::StaleSource)
    ));

    let mut other_hello = publisher(
        PublisherKind::Event,
        10,
        json!({"name":"session.status","session_id":"ses-other","payload":{"sessionID":"ses-other","status":{"type":"busy"}}}),
    );
    other_hello.publisher.id = "550e8400-e29b-41d4-a716-446655440010".into();
    other_hello.publisher.generation = "550e8400-e29b-41d4-a716-446655440011".into();
    other_hello.session_id = "ses-other".into();
    other_hello.opencode.pid = 11;
    other_hello.opencode.starttime_ticks = 101;
    other_hello.kitty.as_mut().unwrap().pid = 21;
    other_hello.kitty.as_mut().unwrap().starttime_ticks = 201;
    other_hello.publisher.id = "publisher-other".into();
    other_hello.publisher.generation = "generation-other".into();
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
    let mut other_event = publisher(
        PublisherKind::Event,
        11,
        json!({"name":"session.status","session_id":"ses-other","payload":{"status":{"type":"busy"}}}),
    );
    other_event.publisher.id = "550e8400-e29b-41d4-a716-446655440010".into();
    other_event.publisher.generation = "550e8400-e29b-41d4-a716-446655440011".into();
    other_event.session_id = "ses-other".into();
    other_event.opencode.pid = 11;
    other_event.opencode.starttime_ticks = 101;
    other_event.kitty.as_mut().unwrap().pid = 21;
    other_event.kitty.as_mut().unwrap().starttime_ticks = 201;
    other_event.publisher.id = "publisher-other".into();
    other_event.publisher.generation = "generation-other".into();
    other_event.publisher.id = "publisher-other".into();
    other_event.publisher.generation = "generation-other".into();
    actor
        .handle(Command::Publisher(other_event), time(2))
        .unwrap();

    let snapshot = actor.projection(time(6)).unwrap();
    assert_eq!(snapshot.slots["3"].color, Color::Idle);
    assert_eq!(snapshot.slots["4"].color, Color::Busy);
}

#[test]
fn event_source_high_water_survives_restore_and_keeps_new_generations_independent() {
    let path = database_path("high-water-reopen");
    let source_a_event = event(8, "session.status", "ses-root", json!({"status":"busy"}));

    {
        let mut actor = Actor::new(Store::open(&path, 0).unwrap(), "generation-a");
        actor
            .handle(
                Command::Publisher(event(
                    1,
                    "session.status",
                    "ses-root",
                    json!({"status":"busy"}),
                )),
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
            .handle(Command::Publisher(source_a_event.clone()), time(2))
            .unwrap();
        assert_eq!(
            actor.projection(time(2)).unwrap().slots["3"].color,
            Color::Busy
        );
    }

    {
        let mut restored =
            Actor::restore(Store::open(&path, 3_000).unwrap(), "generation-b").unwrap();
        restored
            .handle(
                Command::Liveness {
                    binding: binding(),
                    outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
                },
                time(3),
            )
            .unwrap();

        let before_stale = Store::open(&path, 3_000).unwrap();
        let durable_row_before = before_stale.session_detail("ses-root").unwrap();
        let durable_projection_before = before_stale.projection_state().unwrap();
        drop(before_stale);

        for stale_sequence in [7, 8] {
            let stale = event(
                stale_sequence,
                "session.status",
                "ses-root",
                json!({"status":"idle"}),
            );
            assert!(matches!(
                restored.handle(Command::Publisher(stale), time(4)),
                Err(session_reconciler::actor::ActorError::StaleSource)
            ));
        }
        let after_stale = Store::open(&path, 4_000).unwrap();
        assert_eq!(
            after_stale.session_detail("ses-root").unwrap(),
            durable_row_before
        );
        assert_eq!(
            after_stale.projection_state().unwrap(),
            durable_projection_before
        );
        drop(after_stale);

        restored
            .handle(
                Command::Publisher(event(
                    9,
                    "session.status",
                    "ses-root",
                    json!({"status":"idle"}),
                )),
                time(5),
            )
            .unwrap();

        let source_b_hello = publisher_variant(
            PublisherKind::Event,
            1,
            json!({"name":"session.status","session_id":"ses-other","payload":{"sessionID":"ses-other","status":{"type":"busy"}}}),
            PUBLISHER_ID,
            "550e8400-e29b-41d4-a716-446655440020",
            "ses-other",
            11,
            101,
            21,
            201,
        );
        restored
            .handle(Command::Publisher(source_b_hello), time(6))
            .unwrap();
        let source_b_binding = BindingId::new(
            "ses-other",
            ProcessIdentity::new(BOOT_ID, 11, 101),
            ProcessIdentity::new(BOOT_ID, 21, 201),
        );
        restored
            .handle(
                Command::Liveness {
                    binding: source_b_binding,
                    outcome: CollectorOutcome::Live(Location::new(4, "DP-1")),
                },
                time(7),
            )
            .unwrap();
        restored
            .handle(
                Command::Publisher(publisher_variant(
                    PublisherKind::Event,
                    2,
                    json!({
                        "name":"session.status",
                        "session_id":"ses-other",
                         "payload":{"status":{"type":"busy"}}
                    }),
                    PUBLISHER_ID,
                    "550e8400-e29b-41d4-a716-446655440020",
                    "ses-other",
                    11,
                    101,
                    21,
                    201,
                )),
                time(8),
            )
            .unwrap();
        let snapshot = restored.projection(time(8)).unwrap();
        assert_eq!(snapshot.slots["3"].color, Color::Idle);
        assert_eq!(snapshot.slots["4"].color, Color::Busy);
    }

    let after_newer_events = Store::open(&path, 9_000).unwrap();
    assert_eq!(
        after_newer_events
            .session_detail("ses-root")
            .unwrap()
            .effective_state,
        Some(session_reconciler::rpc::EffectiveState::Idle)
    );
    assert_eq!(
        after_newer_events
            .session_detail("ses-other")
            .unwrap()
            .effective_state,
        Some(session_reconciler::rpc::EffectiveState::Busy)
    );
    drop(after_newer_events);

    {
        let mut restored =
            Actor::restore(Store::open(&path, 9_000).unwrap(), "generation-c").unwrap();
        restored
            .handle(
                Command::Liveness {
                    binding: binding(),
                    outcome: CollectorOutcome::Live(Location::new(3, "DP-1")),
                },
                time(9),
            )
            .unwrap();
        let source_b_binding = BindingId::new(
            "ses-other",
            ProcessIdentity::new(BOOT_ID, 11, 101),
            ProcessIdentity::new(BOOT_ID, 21, 201),
        );
        restored
            .handle(
                Command::Liveness {
                    binding: source_b_binding,
                    outcome: CollectorOutcome::Live(Location::new(4, "DP-1")),
                },
                time(9),
            )
            .unwrap();
        for stale in [
            event(9, "session.status", "ses-root", json!({"status":"busy"})),
            publisher_variant(
                PublisherKind::Event,
                2,
                json!({
                    "name":"session.status",
                    "session_id":"ses-other",
                     "payload":{"status":{"type":"idle"}}
                }),
                PUBLISHER_ID,
                "550e8400-e29b-41d4-a716-446655440020",
                "ses-other",
                11,
                101,
                21,
                201,
            ),
        ] {
            assert!(matches!(
                restored.handle(Command::Publisher(stale), time(10)),
                Err(session_reconciler::actor::ActorError::StaleSource)
            ));
        }
        restored
            .handle(
                Command::Publisher(event(
                    10,
                    "session.status",
                    "ses-root",
                    json!({"status":"busy"}),
                )),
                time(11),
            )
            .unwrap();
        restored
            .handle(
                Command::Publisher(publisher_variant(
                    PublisherKind::Event,
                    3,
                    json!({
                        "name":"session.status",
                        "session_id":"ses-other",
                     "payload":{"status":{"type":"idle"}}
                    }),
                    PUBLISHER_ID,
                    "550e8400-e29b-41d4-a716-446655440020",
                    "ses-other",
                    11,
                    101,
                    21,
                    201,
                )),
                time(12),
            )
            .unwrap();
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn request_replies_before_asks_and_duplicate_lifecycle_events_do_not_invent_waiting() {
    let mut actor = activate_actor();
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
    actor
        .handle(
            Command::Publisher(event(
                3,
                "permission.replied",
                "ses-root",
                json!({"sessionID":"ses-root","requestID":"not-pending","reply":"once"}),
            )),
            time(3),
        )
        .unwrap();
    assert_eq!(
        actor.projection(time(3)).unwrap().slots["3"].color,
        Color::Idle
    );

    for sequence in [4, 5] {
        actor
            .handle(
                Command::Publisher(event(
                    sequence,
                    "permission.asked",
                    "ses-root",
                    permission_payload("per_a", "ses-root"),
                )),
                time(sequence),
            )
            .unwrap();
    }
    assert_eq!(
        actor.projection(time(5)).unwrap().slots["3"].color,
        Color::Permission
    );

    for sequence in [6, 7] {
        actor
            .handle(
                Command::Publisher(event(
                    sequence,
                    "permission.replied",
                    "ses-root",
                    json!({"sessionID":"ses-root","requestID":"per_a","reply":"once"}),
                )),
                time(sequence),
            )
            .unwrap();
    }
    assert_eq!(
        actor.projection(time(7)).unwrap().slots["3"].color,
        Color::Idle
    );
}

#[test]
fn delayed_goodbye_from_a_superseded_source_cannot_deactivate_its_replacement() {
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

    let mut replacement_hello = publisher(
        PublisherKind::Event,
        1,
        json!({"name":"session.status","session_id":"ses-replacement","payload":{"sessionID":"ses-replacement","status":{"type":"busy"}}}),
    );
    replacement_hello.publisher.id = "550e8400-e29b-41d4-a716-446655440020".into();
    replacement_hello.publisher.generation = "550e8400-e29b-41d4-a716-446655440021".into();
    replacement_hello.session_id = "ses-replacement".into();
    replacement_hello.opencode.pid = 11;
    replacement_hello.opencode.starttime_ticks = 101;
    actor
        .handle(Command::Publisher(replacement_hello), time(3))
        .unwrap();
    actor
        .handle(
            Command::Liveness {
                binding: BindingId::new(
                    "ses-replacement",
                    ProcessIdentity::new(BOOT_ID, 11, 101),
                    ProcessIdentity::new(BOOT_ID, 20, 200),
                ),
                outcome: CollectorOutcome::Live(Location::new(4, "DP-2")),
            },
            time(4),
        )
        .unwrap();

    let mut replacement_event = publisher(
        PublisherKind::Event,
        2,
        json!({"name":"session.status","session_id":"ses-replacement","payload":{"status":{"type":"idle"}}}),
    );
    replacement_event.publisher.id = "550e8400-e29b-41d4-a716-446655440020".into();
    replacement_event.publisher.generation = "550e8400-e29b-41d4-a716-446655440021".into();
    replacement_event.session_id = "ses-replacement".into();
    replacement_event.opencode.pid = 11;
    replacement_event.opencode.starttime_ticks = 101;
    actor
        .handle(Command::Publisher(replacement_event), time(5))
        .unwrap();
    actor
        .handle(
            Command::Publisher(publisher(
                PublisherKind::Goodbye,
                3,
                json!({"disable_restore":true}),
            )),
            time(6),
        )
        .unwrap_err();

    let snapshot = actor.projection(time(6)).unwrap();
    assert_eq!(snapshot.slots["4"].color, Color::Idle);
    assert!(!snapshot.slots.contains_key("3"));
}

#[test]
fn wall_clock_discontinuity_does_not_age_monotonic_liveness_or_confirm_semantics() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
            Timestamp {
                monotonic_seconds: 2,
                unix_ms: 10_000,
            },
        )
        .unwrap();

    actor
        .handle(
            Command::Tick,
            Timestamp {
                monotonic_seconds: 3,
                unix_ms: 9_000_000_000_000,
            },
        )
        .unwrap();
    let snapshot = actor
        .projection(Timestamp {
            monotonic_seconds: 3,
            unix_ms: 9_000_000_000_000,
        })
        .unwrap();

    assert_eq!(snapshot.slots["3"].color, Color::Busy);
    assert_eq!(snapshot.generated_at_unix_ms, 9_000_000_000_000);
}

#[test]
fn event_reducer_accepts_child_first_and_later_reconnects_it_to_a_root() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "permission.asked",
                "ses-child",
                permission_payload("per_child", "ses-child"),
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
                session_payload("ses-child", Some("ses-root")),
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
                session_payload("ses-root", None),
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
            Command::Publisher(event(
                5,
                "session.deleted",
                "ses-root",
                session_payload("ses-root", None),
            )),
            time(5),
        )
        .unwrap();
    assert!(actor.projection(time(5)).unwrap().slots.is_empty());
}

#[test]
fn deleting_a_cyclic_subtree_terminates_and_preserves_unrelated_descendants() {
    let mut actor = activate_actor();
    actor
        .handle(
            Command::Publisher(event(
                2,
                "session.status",
                "ses-root",
                json!({"status":{"type":"busy"}}),
            )),
            time(2),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                3,
                "session.created",
                "ses-a",
                session_payload("ses-a", Some("ses-b")),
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
                session_payload("ses-b", Some("ses-a")),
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
                session_payload("ses-c", Some("ses-root")),
            )),
            time(5),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                6,
                "permission.asked",
                "ses-c",
                permission_payload("per_c", "ses-c"),
            )),
            time(6),
        )
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                7,
                "session.deleted",
                "ses-a",
                session_payload("ses-a", Some("ses-b")),
            )),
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
    let mut other_hello = publisher(
        PublisherKind::Event,
        10,
        json!({"name":"session.status","session_id":"ses-other","payload":{"sessionID":"ses-other","status":{"type":"busy"}}}),
    );
    other_hello.session_id = "ses-other".into();
    other_hello.opencode.pid = 11;
    other_hello.opencode.starttime_ticks = 101;
    other_hello.kitty.as_mut().unwrap().pid = 21;
    other_hello.kitty.as_mut().unwrap().starttime_ticks = 201;
    other_hello.publisher.id = "publisher-other".into();
    other_hello.publisher.generation = "generation-other".into();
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
        11,
        json!({"name":"session.status","session_id":"ses-other","payload":{"status":{"type":"idle"}}}),
    );
    other_event.session_id = "ses-other".into();
    other_event.opencode.pid = 11;
    other_event.opencode.starttime_ticks = 101;
    other_event.kitty.as_mut().unwrap().pid = 21;
    other_event.kitty.as_mut().unwrap().starttime_ticks = 201;
    other_event.publisher.id = "publisher-other".into();
    other_event.publisher.generation = "generation-other".into();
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
fn parent_update_recomputes_the_current_root_projection() {
    let mut actor = activate_actor();
    let mut other_hello = publisher(
        PublisherKind::Event,
        10,
        json!({"name":"session.status","session_id":"ses-other","payload":{"sessionID":"ses-other","status":{"type":"busy"}}}),
    );
    other_hello.session_id = "ses-other".into();
    other_hello.opencode.pid = 11;
    other_hello.opencode.starttime_ticks = 101;
    other_hello.kitty.as_mut().unwrap().pid = 21;
    other_hello.kitty.as_mut().unwrap().starttime_ticks = 201;
    other_hello.publisher.id = "publisher-other".into();
    other_hello.publisher.generation = "generation-other".into();
    other_hello.publisher.id = "publisher-other".into();
    other_hello.publisher.generation = "generation-other".into();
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
        11,
        json!({"name":"session.status","session_id":"ses-other","payload":{"status":{"type":"idle"}}}),
    );
    other_status.session_id = "ses-other".into();
    other_status.opencode.pid = 11;
    other_status.opencode.starttime_ticks = 101;
    other_status.kitty.as_mut().unwrap().pid = 21;
    other_status.kitty.as_mut().unwrap().starttime_ticks = 201;
    other_status.publisher.id = "publisher-other".into();
    other_status.publisher.generation = "generation-other".into();
    actor
        .handle(Command::Publisher(other_status), time(3))
        .unwrap();
    actor
        .handle(
            Command::Publisher(event(
                4,
                "session.created",
                "ses-child",
                session_payload("ses-child", Some("ses-root")),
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
                json!({
                    "id": "que_move",
                    "sessionID": "ses-child",
                    "questions": [{
                        "question": "Continue?",
                        "header": "Continue",
                        "options": [{"label": "Yes", "description": "Continue"}]
                    }]
                }),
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
                session_payload("ses-child", Some("ses-other")),
            )),
            time(6),
        )
        .unwrap();
    let snapshot = actor.projection(time(6)).unwrap();
    assert_eq!(snapshot.slots["3"].color, Color::Idle);
    assert_eq!(snapshot.slots["4"].color, Color::Idle);
    assert_eq!(actor.take_projection_trace(), vec!["ses-root".to_owned()]);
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
    assert_eq!(
        actor.projection(time(2)).unwrap().slots["3"].color,
        Color::Unknown
    );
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
                Command::Publisher(event(
                    1,
                    "session.status",
                    "ses-root",
                    json!({"status":"busy"}),
                )),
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
            Command::Publisher(event(
                3,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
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
    assert_eq!(
        actor.projection(time(5)).unwrap().slots["3"].color,
        Color::Busy
    );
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
                Command::Publisher(event(
                    1,
                    "session.status",
                    "ses-root",
                    json!({"status":"busy"}),
                )),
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

        result.unwrap();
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
            Command::Publisher(event(
                1,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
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
                session_payload("ses-root", None),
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
    assert_eq!(rows[0].title, "ses-root");
    assert_eq!(rows[0].workspace, Some(13));
    assert_eq!(rows[0].effective_state, Some(EffectiveState::Idle));
}

#[test]
fn definitive_liveness_loss_removes_the_durable_live_query_row_and_projection() {
    let mut actor = Actor::new(Store::in_memory(0).unwrap(), "generation-a");
    actor
        .handle(
            Command::Publisher(event(
                1,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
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
            Command::Publisher(event(
                1,
                "session.status",
                "ses-root",
                json!({"status":"busy"}),
            )),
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
