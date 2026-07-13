use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT_TEMP_DIR: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let number = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "session-reconciler-main-exit-{}-{number}",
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

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_session-reconciler"))
}

#[test]
fn binary_exits_nonzero_when_required_runtime_configuration_is_missing() {
    let output = binary().env_clear().output().unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("session-reconciler configuration error: MissingRuntimeDirectory"));
}

#[test]
fn binary_exits_nonzero_when_daemon_startup_cannot_create_its_data_parent() {
    let temporary = TempDir::new();
    let blocker = temporary.path().join("not-a-directory");
    fs::write(&blocker, "blocker").unwrap();
    let output = binary()
        .env(
            "SESSION_RECONCILER_RUNTIME_DIR",
            temporary.path().join("runtime"),
        )
        .env(
            "SESSION_RECONCILER_DATA_PATH",
            blocker.join("session-reconciler.db"),
        )
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("session-reconciler stopped:"));
}
