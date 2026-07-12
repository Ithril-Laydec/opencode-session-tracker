use crate::domain::{BindingId, DomainReducer, Location};

pub trait CommandRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<String, proc::AdapterError>;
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
            CollectorOutcome::Live(window) => i3::resolve_window_location(self.commands, window),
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
    binding: &BindingId,
    now: u64,
    report: CollectorOutcome<Location>,
) {
    match report {
        CollectorOutcome::Live(_) => reducer.report_liveness(binding, now, true),
        CollectorOutcome::Absent => reducer.report_liveness(binding, now, false),
        CollectorOutcome::TransientError => {}
    }
    reducer.expire_liveness(now);
}
