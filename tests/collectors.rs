use std::collections::HashMap;

use session_reconciler::{
    collectors::{
        apply_liveness,
        i3::{observe_location, resolve_window_location, LocationObservation},
        is_liveness_due,
        kitty::{resolve_x11_window, CommandOutput, CommandRunner},
        proc::{read_expected_process, AdapterError, ProcAdapter, ProcessKind},
        CollectorOutcome, LivenessCollector,
    },
    domain::{BindingId, BindingState, DomainReducer, ProcessIdentity, PublisherSource},
    store::Store,
};

struct FakeProc {
    boot_id: Result<String, AdapterError>,
    stats: HashMap<u32, Result<String, AdapterError>>,
    cmdlines: HashMap<u32, Result<Vec<u8>, AdapterError>>,
}

struct FakeCommands {
    xdotool_output: Result<CommandOutput, AdapterError>,
}

impl CommandRunner for FakeCommands {
    fn run(&self, program: &str, args: &[String]) -> Result<CommandOutput, AdapterError> {
        assert_eq!(program, "xdotool");
        assert_eq!(args, ["search", "--pid", "99"]);
        self.xdotool_output.clone()
    }
}

impl ProcAdapter for FakeProc {
    fn boot_id(&self) -> Result<String, AdapterError> {
        self.boot_id.clone()
    }

    fn stat(&self, pid: u32) -> Result<String, AdapterError> {
        self.stats
            .get(&pid)
            .expect("fixture supplies the requested stat")
            .clone()
    }

    fn cmdline(&self, pid: u32) -> Result<Vec<u8>, AdapterError> {
        self.cmdlines
            .get(&pid)
            .expect("fixture supplies the requested command line")
            .clone()
    }
}

#[test]
fn proc_validation_reads_boot_and_start_time_after_a_parenthesized_command_name() {
    let proc = FakeProc {
        boot_id: Ok("boot-a".into()),
        stats: HashMap::from([(
            4242,
            Ok(
                "4242 (OpenCode (worker) name) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 987654 0"
                    .into(),
            ),
        )]),
        cmdlines: HashMap::from([(4242, Ok(b"/usr/bin/opencode\0serve\0".to_vec()))]),
    };
    let expected = ProcessIdentity::new("boot-a", 4242, 987654);

    assert_eq!(
        read_expected_process(&proc, &expected, ProcessKind::OpenCode),
        CollectorOutcome::Live(expected)
    );
}

#[test]
fn proc_validation_rejects_a_reused_pid_but_keeps_read_failures_transient() {
    let reused_pid = FakeProc {
        boot_id: Ok("boot-a".into()),
        stats: HashMap::from([(
            4242,
            Ok("4242 (opencode) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 987655 0".into()),
        )]),
        cmdlines: HashMap::from([(4242, Ok(b"opencode\0".to_vec()))]),
    };
    let unavailable = FakeProc {
        boot_id: Err(AdapterError::Unavailable),
        stats: HashMap::new(),
        cmdlines: HashMap::new(),
    };
    let expected = ProcessIdentity::new("boot-a", 4242, 987654);

    assert_eq!(
        read_expected_process(&reused_pid, &expected, ProcessKind::OpenCode),
        CollectorOutcome::Absent
    );
    assert_eq!(
        read_expected_process(&unavailable, &expected, ProcessKind::OpenCode),
        CollectorOutcome::TransientError
    );
}

#[test]
fn proc_validation_rejects_a_process_from_a_different_boot() {
    let proc = FakeProc {
        boot_id: Ok("boot-b".into()),
        stats: HashMap::from([(
            4242,
            Ok("4242 (opencode) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 987654 0".into()),
        )]),
        cmdlines: HashMap::from([(4242, Ok(b"opencode\0".to_vec()))]),
    };
    let expected = ProcessIdentity::new("boot-a", 4242, 987654);

    assert_eq!(
        read_expected_process(&proc, &expected, ProcessKind::OpenCode),
        CollectorOutcome::Absent
    );
}

#[test]
fn kitty_resolution_parses_the_x11_window_from_fake_xdotool_output() {
    let commands = FakeCommands {
        xdotool_output: Ok(CommandOutput::success("7340123\n")),
    };

    assert_eq!(
        resolve_x11_window(&commands, 99),
        CollectorOutcome::Live(7340123)
    );
}

#[test]
fn kitty_resolution_distinguishes_no_window_from_malformed_xdotool_data() {
    let no_window = FakeCommands {
        xdotool_output: Ok(CommandOutput::success("\n")),
    };
    let malformed = FakeCommands {
        xdotool_output: Ok(CommandOutput::success("not-a-window\n")),
    };

    assert_eq!(resolve_x11_window(&no_window, 99), CollectorOutcome::Absent);
    assert_eq!(
        resolve_x11_window(&malformed, 99),
        CollectorOutcome::TransientError
    );
}

#[test]
fn kitty_resolution_treats_xdotool_exit_one_without_diagnostics_as_no_matching_window() {
    let no_match = FakeCommands {
        xdotool_output: Ok(CommandOutput::exited(1, "", "")),
    };

    assert_eq!(resolve_x11_window(&no_match, 99), CollectorOutcome::Absent);
}

#[test]
fn kitty_resolution_keeps_x11_display_and_authentication_failures_transient() {
    for stderr in [
        "Can't open display: :99",
        "X11 connection rejected because of wrong authentication.",
        "Authorization required, but no authorization protocol specified",
        "XAUTHORITY file is not readable",
    ] {
        let commands = FakeCommands {
            xdotool_output: Ok(CommandOutput::exited(1, "", stderr)),
        };

        assert_eq!(
            resolve_x11_window(&commands, 99),
            CollectorOutcome::TransientError,
            "{stderr}"
        );
    }
}

#[test]
fn kitty_command_runner_failures_are_transient() {
    for error in [AdapterError::Missing, AdapterError::Unavailable] {
        let command_error = FakeCommands {
            xdotool_output: Err(error),
        };

        assert_eq!(
            resolve_x11_window(&command_error, 99),
            CollectorOutcome::TransientError
        );
    }
}

#[test]
fn kitty_resolution_fails_closed_when_xdotool_reports_multiple_valid_windows() {
    let commands = FakeCommands {
        xdotool_output: Ok(CommandOutput::success("7340123\n7340124\n")),
    };

    assert_eq!(resolve_x11_window(&commands, 99), CollectorOutcome::Absent);
}

struct FakeI3 {
    tree: Result<CommandOutput, AdapterError>,
}

impl CommandRunner for FakeI3 {
    fn run(&self, program: &str, args: &[String]) -> Result<CommandOutput, AdapterError> {
        assert_eq!(program, "i3-msg");
        assert_eq!(args, ["-t", "get_tree"]);
        self.tree.clone()
    }
}

#[test]
fn i3_resolution_finds_the_real_workspace_and_output_for_the_x11_window() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"DP-1","nodes":[{"type":"workspace","num":13,"nodes":[{"type":"con","window":7340123}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::Live(session_reconciler::domain::Location::new(13, "DP-1"))
    );
}

#[test]
fn i3_resolution_ignores_non_window_container_nodes_with_null_window_fields() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","window":null,"nodes":[{"type":"output","name":"DP-1","window":null,"nodes":[{"type":"workspace","num":13,"window":null,"nodes":[{"type":"con","window":7340123}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::Live(session_reconciler::domain::Location::new(13, "DP-1"))
    );
}

#[test]
fn i3_resolution_walks_floating_nodes_for_the_window_location() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"HDMI-1","nodes":[{"type":"workspace","num":3,"floating_nodes":[{"type":"floating_con","window":7340123}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::Live(session_reconciler::domain::Location::new(3, "HDMI-1"))
    );
}

#[test]
fn i3_resolution_ignores_scratch_workspace_before_numeric_target() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"__i3","nodes":[{"type":"workspace","name":"__i3_scratch","num":-1,"floating_nodes":[{"type":"floating_con","window":9999999}]},{"type":"workspace","name":"DP-1","num":13,"nodes":[{"type":"con","window":7340123}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::Live(session_reconciler::domain::Location::new(13, "__i3"))
    );
}

#[test]
fn i3_resolution_ignores_scratch_workspace_after_numeric_target_and_does_not_project_it() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"DP-1","nodes":[{"type":"workspace","num":13,"nodes":[{"type":"con","window":7340123}]},{"type":"workspace","name":"__i3_scratch","num":-1,"floating_nodes":[{"type":"floating_con","window":9999999}]}]}]}"#,
        )),
    };
    let scratch_target = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"DP-1","nodes":[{"type":"workspace","num":13,"nodes":[{"type":"con","window":7340123}]},{"type":"workspace","name":"__i3_scratch","num":-1,"floating_nodes":[{"type":"floating_con","window":9999999}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::Live(session_reconciler::domain::Location::new(13, "DP-1"))
    );
    assert_eq!(
        resolve_window_location(&scratch_target, 9999999),
        CollectorOutcome::Absent
    );
}

#[test]
fn i3_resolution_keeps_unrelated_malformed_internal_branches_from_poisoning_target() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"__i3","nodes":[{"type":"workspace","name":"__i3_scratch","num":"-1","nodes":"internal"},{"type":"workspace","num":13,"nodes":[{"type":"con","window":7340123}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::Live(session_reconciler::domain::Location::new(13, "__i3"))
    );
}

#[test]
fn i3_resolution_does_not_project_a_window_under_a_non_numeric_internal_workspace() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"DP-1","nodes":[{"type":"workspace","name":"__i3_scratch","num":"__i3_scratch","floating_nodes":[{"type":"floating_con","window":7340123}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::Absent
    );
}

#[test]
fn i3_resolution_fails_closed_when_the_target_branch_is_malformed() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"DP-1","nodes":[{"type":"workspace","num":13,"nodes":[{"type":"con","window":"7340123"}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::TransientError
    );
}

#[test]
fn i3_resolution_treats_malformed_json_and_command_failure_as_transient() {
    let malformed = FakeI3 {
        tree: Ok(CommandOutput::success("not-json")),
    };
    let command_failure = FakeI3 {
        tree: Err(AdapterError::Unavailable),
    };

    assert_eq!(
        resolve_window_location(&malformed, 7340123),
        CollectorOutcome::TransientError
    );
    assert_eq!(
        resolve_window_location(&command_failure, 7340123),
        CollectorOutcome::TransientError
    );
}

#[test]
fn i3_resolution_fails_closed_when_the_tree_contains_duplicate_window_matches() {
    let i3 = FakeI3 {
        tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"DP-1","nodes":[{"type":"workspace","num":3,"nodes":[{"type":"con","window":7340123}]},{"type":"workspace","num":13,"nodes":[{"type":"con","window":7340123}]}]}]}"#,
        )),
    };

    assert_eq!(
        resolve_window_location(&i3, 7340123),
        CollectorOutcome::Absent
    );
}

#[test]
fn movement_observation_exposes_the_latest_validated_restore_location_without_persisting_it() {
    let previous = session_reconciler::domain::Location::new(3, "HDMI-1");
    let latest = session_reconciler::domain::Location::new(13, "DP-1");

    assert_eq!(
        observe_location(Some(&previous), CollectorOutcome::Live(latest.clone())),
        Some(LocationObservation::Moved(latest))
    );
}

#[test]
fn movement_observation_does_not_replace_a_location_from_an_invalid_report() {
    let current = session_reconciler::domain::Location::new(13, "DP-1");

    assert_eq!(
        observe_location(Some(&current), CollectorOutcome::Live(current.clone())),
        Some(LocationObservation::Unchanged)
    );
    assert_eq!(
        observe_location(Some(&current), CollectorOutcome::TransientError),
        None
    );
}

struct FakeDesktop {
    xdotool_output: Result<CommandOutput, AdapterError>,
    i3_tree: Result<CommandOutput, AdapterError>,
}

fn store_for(binding: &BindingId) -> Store {
    let mut store = Store::in_memory(0).unwrap();
    store.ensure_session(&binding.session_id, 0).unwrap();
    store
}

impl CommandRunner for FakeDesktop {
    fn run(&self, program: &str, _args: &[String]) -> Result<CommandOutput, AdapterError> {
        match program {
            "xdotool" => self.xdotool_output.clone(),
            "i3-msg" => self.i3_tree.clone(),
            unexpected => panic!("unexpected desktop command: {unexpected}"),
        }
    }
}

#[test]
fn liveness_boundary_polls_each_second_refreshes_validated_bindings_and_expires_transients_at_30s()
{
    let binding = BindingId::new(
        "ses-live",
        ProcessIdentity::new("boot-a", 10, 100),
        ProcessIdentity::new("boot-a", 20, 200),
    );
    let proc = FakeProc {
        boot_id: Ok("boot-a".into()),
        stats: HashMap::from([
            (
                10,
                Ok("10 (opencode) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 100 0".into()),
            ),
            (
                20,
                Ok("20 (kitty) S 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 200 0".into()),
            ),
        ]),
        cmdlines: HashMap::from([(10, Ok(b"/usr/bin/opencode\0serve\0".to_vec()))]),
    };
    let desktop = FakeDesktop {
        xdotool_output: Ok(CommandOutput::success("7340123\n")),
        i3_tree: Ok(CommandOutput::success(
            r#"{"type":"root","nodes":[{"type":"output","name":"DP-1","nodes":[{"type":"workspace","num":13,"nodes":[{"type":"con","window":7340123}]}]}]}"#,
        )),
    };
    let mut reducer = DomainReducer::default();
    let mut store = store_for(&binding);
    reducer.activate(
        binding.clone(),
        PublisherSource::new("publisher", "generation"),
        0,
    );

    assert!(!is_liveness_due(Some(0), 0));
    assert!(is_liveness_due(Some(0), 1));
    assert_eq!(
        LivenessCollector::new(&proc, &desktop).collect(&binding),
        CollectorOutcome::Live(session_reconciler::domain::Location::with_target(
            13,
            "DP-1",
            7_340_123,
            "oc_ses-live",
        ))
    );
    apply_liveness(
        &mut reducer,
        &mut store,
        &binding,
        1,
        500,
        CollectorOutcome::Live(session_reconciler::domain::Location::new(3, "HDMI-1")),
    )
    .unwrap();
    assert_eq!(
        store.preferred_restore_location("ses-live").unwrap(),
        Some(session_reconciler::domain::Location::new(3, "HDMI-1"))
    );
    apply_liveness(
        &mut reducer,
        &mut store,
        &binding,
        29,
        1_000,
        CollectorOutcome::Live(session_reconciler::domain::Location::new(13, "DP-1")),
    )
    .unwrap();
    assert_eq!(
        reducer.location(&binding),
        Some(session_reconciler::domain::Location::new(13, "DP-1"))
    );
    assert_eq!(
        store.preferred_restore_location("ses-live").unwrap(),
        Some(session_reconciler::domain::Location::new(13, "DP-1"))
    );
    apply_liveness(
        &mut reducer,
        &mut store,
        &binding,
        58,
        2_000,
        CollectorOutcome::TransientError,
    )
    .unwrap();
    assert_eq!(reducer.state(&binding), Some(BindingState::Active));
    assert_eq!(
        reducer.location(&binding),
        Some(session_reconciler::domain::Location::new(13, "DP-1"))
    );
    assert_eq!(
        store.preferred_restore_location("ses-live").unwrap(),
        Some(session_reconciler::domain::Location::new(13, "DP-1"))
    );
    apply_liveness(
        &mut reducer,
        &mut store,
        &binding,
        59,
        3_000,
        CollectorOutcome::TransientError,
    )
    .unwrap();
    assert_eq!(reducer.state(&binding), Some(BindingState::Dead));
    assert_eq!(
        store.preferred_restore_location("ses-live").unwrap(),
        Some(session_reconciler::domain::Location::new(13, "DP-1"))
    );
}

#[test]
fn liveness_boundary_kills_on_definitive_absence_without_treating_a_transient_as_death() {
    let binding = BindingId::new(
        "ses-absence",
        ProcessIdentity::new("boot-a", 10, 100),
        ProcessIdentity::new("boot-a", 20, 200),
    );
    let mut reducer = DomainReducer::default();
    let mut store = store_for(&binding);
    reducer.activate(
        binding.clone(),
        PublisherSource::new("publisher", "generation"),
        0,
    );

    apply_liveness(
        &mut reducer,
        &mut store,
        &binding,
        1,
        1_000,
        CollectorOutcome::TransientError,
    )
    .unwrap();
    assert_eq!(reducer.state(&binding), Some(BindingState::Active));
    apply_liveness(
        &mut reducer,
        &mut store,
        &binding,
        2,
        2_000,
        CollectorOutcome::Absent,
    )
    .unwrap();
    assert_eq!(reducer.state(&binding), Some(BindingState::Dead));
    assert_eq!(reducer.location(&binding), None);
    assert_eq!(
        store.preferred_restore_location("ses-absence").unwrap(),
        None
    );
}
