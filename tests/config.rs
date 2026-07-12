use std::path::Path;

use session_reconciler::config::{Config, Schedule};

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
