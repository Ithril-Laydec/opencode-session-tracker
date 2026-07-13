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
