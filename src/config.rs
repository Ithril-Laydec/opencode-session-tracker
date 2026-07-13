use std::path::{Path, PathBuf};

use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Schedule {
    pub inventory_seconds: u64,
    pub semantic_degradation_seconds: u64,
    pub liveness_seconds: u64,
    pub removal_seconds: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    pub runtime_dir: PathBuf,
    pub snapshot_path: PathBuf,
    pub data_path: PathBuf,
    pub schedule: Schedule,
}

impl Config {
    pub fn for_xdg(runtime_root: &Path, data_root: &Path) -> Self {
        let runtime_dir = runtime_root.join("opencode-session-reconciler");
        Self {
            snapshot_path: runtime_dir.join("polybar-snapshot.json"),
            runtime_dir,
            data_path: data_root.join("opencode/session-reconciler.db"),
            schedule: Schedule {
                inventory_seconds: 2,
                semantic_degradation_seconds: 5,
                liveness_seconds: 1,
                removal_seconds: 30,
            },
        }
    }
}

pub fn fresh_generation() -> String {
    Uuid::new_v4().to_string()
}
