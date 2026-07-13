use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::domain::Color;
use serde::Serialize;

static NEXT_TEMP_FILE: AtomicU64 = AtomicU64::new(0);

pub const SNAPSHOT_SCHEMA_VERSION: u8 = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Slot {
    pub color: Color,
    pub degraded: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub daemon_generation: String,
    pub revision: u64,
    pub generated_at_unix_ms: i64,
    pub slots: BTreeMap<String, Slot>,
}

pub fn write_atomic(path: &Path, snapshot: &Snapshot) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "snapshot path must have a parent directory",
        )
    })?;
    fs::create_dir_all(parent)?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

    let encoded = serde_json::to_vec(&SnapshotWire::from(snapshot)).map_err(io::Error::other)?;
    let temporary = parent.join(format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("snapshot"),
        std::process::id(),
        NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed),
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(&encoded)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[derive(Serialize)]
struct SnapshotWire<'a> {
    schema_version: u8,
    daemon_generation: &'a str,
    revision: u64,
    generated_at_unix_ms: i64,
    slots: BTreeMap<&'a str, SlotWire>,
}

#[derive(Serialize)]
struct SlotWire {
    color: &'static str,
    degraded: bool,
}

impl<'a> From<&'a Snapshot> for SnapshotWire<'a> {
    fn from(snapshot: &'a Snapshot) -> Self {
        Self {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            daemon_generation: &snapshot.daemon_generation,
            revision: snapshot.revision,
            generated_at_unix_ms: snapshot.generated_at_unix_ms,
            slots: snapshot
                .slots
                .iter()
                .map(|(slot, value)| {
                    (
                        slot.as_str(),
                        SlotWire {
                            color: color_name(value.color),
                            degraded: value.degraded,
                        },
                    )
                })
                .collect(),
        }
    }
}

fn color_name(color: Color) -> &'static str {
    match color {
        Color::Permission => "permission",
        Color::Idle => "idle",
        Color::Busy => "busy",
        Color::Unknown => "unknown",
    }
}
