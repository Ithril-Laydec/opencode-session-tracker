use crate::{
    domain::{BindingId, BindingState, DomainReducer, Location},
    store::{Store, StoreResult},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandOutput {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn success(stdout: impl Into<String>) -> Self {
        Self {
            status: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    pub fn exited(status: i32, stdout: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }
}

pub trait CommandRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<CommandOutput, proc::AdapterError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CollectorOutcome<T> {
    Live(T),
    Absent,
    TransientError,
}

pub mod i3;
pub mod kitty;
pub mod proc;

pub const LIVENESS_INTERVAL_SECONDS: u64 = 1;

pub struct LivenessCollector<'a, P, C> {
    proc: &'a P,
    commands: &'a C,
}

impl<'a, P, C> LivenessCollector<'a, P, C>
where
    P: proc::ProcAdapter,
    C: CommandRunner,
{
    pub fn new(proc: &'a P, commands: &'a C) -> Self {
        Self { proc, commands }
    }

    pub fn collect(&self, binding: &BindingId) -> CollectorOutcome<Location> {
        match proc::read_expected_process(self.proc, &binding.opencode, proc::ProcessKind::OpenCode)
        {
            CollectorOutcome::Live(_) => {}
            CollectorOutcome::Absent => return CollectorOutcome::Absent,
            CollectorOutcome::TransientError => return CollectorOutcome::TransientError,
        }
        match proc::read_expected_process(self.proc, &binding.kitty, proc::ProcessKind::Kitty) {
            CollectorOutcome::Live(_) => {}
            CollectorOutcome::Absent => return CollectorOutcome::Absent,
            CollectorOutcome::TransientError => return CollectorOutcome::TransientError,
        }
        match kitty::resolve_x11_window(self.commands, binding.kitty.pid) {
            CollectorOutcome::Live(window) => {
                match i3::resolve_window_location(self.commands, window) {
                    CollectorOutcome::Live(mut location) => {
                        location.x11_window = Some(window);
                        location.i3_mark = Some(format!("oc_{}", binding.session_id));
                        CollectorOutcome::Live(location)
                    }
                    CollectorOutcome::Absent => CollectorOutcome::Absent,
                    CollectorOutcome::TransientError => CollectorOutcome::TransientError,
                }
            }
            CollectorOutcome::Absent => CollectorOutcome::Absent,
            CollectorOutcome::TransientError => CollectorOutcome::TransientError,
        }
    }
}

pub fn is_liveness_due(last_collected_at: Option<u64>, now: u64) -> bool {
    last_collected_at.is_none_or(|last_collected_at| {
        now.saturating_sub(last_collected_at) >= LIVENESS_INTERVAL_SECONDS
    })
}

pub fn apply_liveness(
    reducer: &mut DomainReducer,
    store: &mut Store,
    binding: &BindingId,
    now_monotonic: u64,
    now_unix_ms: i64,
    report: CollectorOutcome<Location>,
) -> StoreResult<()> {
    match report {
        CollectorOutcome::Live(location) => {
            if matches!(
                reducer.state(binding),
                Some(BindingState::Active | BindingState::Detached)
            ) {
                match i3::observe_location(
                    reducer.location(binding).as_ref(),
                    CollectorOutcome::Live(location),
                ) {
                    Some(i3::LocationObservation::Moved(location)) => {
                        store.set_preferred_restore_location(
                            &binding.session_id,
                            &location,
                            now_unix_ms,
                        )?;
                        reducer.report_liveness_at_location(binding, now_monotonic, location);
                    }
                    Some(i3::LocationObservation::Unchanged) => {
                        reducer.report_liveness(binding, now_monotonic, true);
                    }
                    None => unreachable!("a live collector outcome always observes a location"),
                }
            }
        }
        CollectorOutcome::Absent => reducer.report_liveness(binding, now_monotonic, false),
        CollectorOutcome::TransientError => {}
    }
    reducer.expire_liveness(now_monotonic);
    Ok(())
}
