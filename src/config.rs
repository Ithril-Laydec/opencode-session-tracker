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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportConfig {
    pub data_path: PathBuf,
    pub legacy_data_path: PathBuf,
    pub opencode_data_path: PathBuf,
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

    pub fn from_environment() -> Result<Self, ConfigError> {
        let runtime_dir = std::env::var_os("SESSION_RECONCILER_RUNTIME_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_RUNTIME_DIR")
                    .map(PathBuf::from)
                    .map(|root| root.join("opencode-session-reconciler"))
            })
            .ok_or(ConfigError::MissingRuntimeDirectory)?;
        let data_path = reconciler_data_path()?;
        Ok(Self {
            snapshot_path: runtime_dir.join("polybar-snapshot.json"),
            runtime_dir,
            data_path,
            schedule: Schedule {
                inventory_seconds: 2,
                semantic_degradation_seconds: 5,
                liveness_seconds: 1,
                removal_seconds: 30,
            },
        })
    }
}

impl ImportConfig {
    pub fn from_environment() -> Result<Self, ConfigError> {
        Ok(Self {
            data_path: path_from_environment_or_data_root(
                "SESSION_RECONCILER_DATA_PATH",
                "opencode/session-reconciler.db",
            )?,
            legacy_data_path: path_from_environment_or_data_root(
                "SESSION_RECONCILER_LEGACY_DATA_PATH",
                "opencode/session-tracker.db",
            )?,
            opencode_data_path: path_from_environment_or_data_root(
                "SESSION_RECONCILER_OPENCODE_DATA_PATH",
                "opencode/opencode.db",
            )?,
        })
    }
}

fn path_from_environment_or_data_root(
    variable: &str,
    default_relative_path: &str,
) -> Result<PathBuf, ConfigError> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(|| data_root().map(|root| root.join(default_relative_path)))
}

fn reconciler_data_path() -> Result<PathBuf, ConfigError> {
    std::env::var_os("SESSION_RECONCILER_DATA_PATH")
        .map(PathBuf::from)
        .map(Ok)
        .unwrap_or_else(|| data_root().map(|root| root.join("opencode/session-reconciler.db")))
}

fn data_root() -> Result<PathBuf, ConfigError> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or(ConfigError::MissingDataDirectory)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigError {
    MissingRuntimeDirectory,
    MissingDataDirectory,
}

pub fn fresh_generation() -> String {
    Uuid::new_v4().to_string()
}
