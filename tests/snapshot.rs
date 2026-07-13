use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use serde_json::json;
use session_reconciler::{
    domain::Color,
    snapshot::{write_atomic, Slot, Snapshot},
};

static NEXT_TEMP_DIR: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let number = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "session-reconciler-snapshot-{}-{number}",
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

#[test]
fn atomic_snapshot_writer_publishes_the_complete_schema_v1_document_with_private_permissions() {
    let runtime = TempDir::new();
    let path = runtime.path().join("polybar-snapshot.json");
    let snapshot = Snapshot {
        daemon_generation: "550e8400-e29b-41d4-a716-446655440000".into(),
        revision: 42,
        generated_at_unix_ms: 1_783_852_800_000,
        slots: BTreeMap::from([
            (
                "1".into(),
                Slot {
                    color: Color::Idle,
                    degraded: false,
                },
            ),
            (
                "3".into(),
                Slot {
                    color: Color::Permission,
                    degraded: true,
                },
            ),
        ]),
    };

    write_atomic(&path, &snapshot).unwrap();

    let document: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        document,
        json!({
            "schema_version": 1,
            "daemon_generation": "550e8400-e29b-41d4-a716-446655440000",
            "revision": 42,
            "generated_at_unix_ms": 1_783_852_800_000i64,
            "slots": {
                "1": {"color": "idle", "degraded": false},
                "3": {"color": "permission", "degraded": true},
            },
        })
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn atomic_snapshot_writer_replaces_the_prior_complete_projection_without_merging_slots() {
    let runtime = TempDir::new();
    let path = runtime.path().join("polybar-snapshot.json");
    let old = Snapshot {
        daemon_generation: "generation-a".into(),
        revision: 7,
        generated_at_unix_ms: 7_000,
        slots: BTreeMap::from([(
            "1".into(),
            Slot {
                color: Color::Busy,
                degraded: true,
            },
        )]),
    };
    let replacement = Snapshot {
        daemon_generation: "generation-b".into(),
        revision: 8,
        generated_at_unix_ms: 8_000,
        slots: BTreeMap::from([(
            "10".into(),
            Slot {
                color: Color::Unknown,
                degraded: false,
            },
        )]),
    };

    write_atomic(&path, &old).unwrap();
    write_atomic(&path, &replacement).unwrap();

    let document: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(document["daemon_generation"], "generation-b");
    assert_eq!(document["revision"], 8);
    assert_eq!(
        document["slots"],
        json!({"10": {"color": "unknown", "degraded": false}})
    );
}
