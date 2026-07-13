use std::path::Path;

use session_reconciler::config::{fresh_generation, Config, Schedule};

#[test]
fn config_uses_the_exact_xdg_reconciler_paths_and_required_schedule() {
    let config = Config::for_xdg(Path::new("/run/user/1000"), Path::new("/data"));

    assert_eq!(
        config.runtime_dir,
        Path::new("/run/user/1000/opencode-session-reconciler")
    );
    assert_eq!(
        config.snapshot_path,
        Path::new("/run/user/1000/opencode-session-reconciler/polybar-snapshot.json")
    );
    assert_eq!(
        config.data_path,
        Path::new("/data/opencode/session-reconciler.db")
    );
    assert_eq!(
        config.schedule,
        Schedule {
            inventory_seconds: 2,
            semantic_degradation_seconds: 5,
            liveness_seconds: 1,
            removal_seconds: 30,
        }
    );
}

#[test]
fn each_daemon_start_receives_a_distinct_uuid_v4_generation() {
    let first = fresh_generation();
    let second = fresh_generation();

    assert_ne!(first, second);
    for generation in [first, second] {
        assert_eq!(generation.len(), 36);
        assert_eq!(&generation[14..15], "4");
        assert!(matches!(&generation[19..20], "8" | "9" | "a" | "b"));
    }
}

#[test]
fn explicit_daemon_environment_paths_override_the_xdg_defaults() {
    let runtime_key = "SESSION_RECONCILER_RUNTIME_DIR";
    let data_key = "SESSION_RECONCILER_DATA_PATH";
    let previous_runtime = std::env::var_os(runtime_key);
    let previous_data = std::env::var_os(data_key);
    std::env::set_var(runtime_key, "/run/user/1000/test-reconciler");
    std::env::set_var(data_key, "/tmp/test-reconciler.db");

    let config = Config::from_environment().unwrap();

    match previous_runtime {
        Some(value) => std::env::set_var(runtime_key, value),
        None => std::env::remove_var(runtime_key),
    }
    match previous_data {
        Some(value) => std::env::set_var(data_key, value),
        None => std::env::remove_var(data_key),
    }
    assert_eq!(
        config.runtime_dir,
        Path::new("/run/user/1000/test-reconciler")
    );
    assert_eq!(
        config.snapshot_path,
        Path::new("/run/user/1000/test-reconciler/polybar-snapshot.json")
    );
    assert_eq!(config.data_path, Path::new("/tmp/test-reconciler.db"));
}
