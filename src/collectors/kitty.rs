use crate::collectors::{proc::AdapterError, CollectorOutcome};

pub use crate::collectors::CommandRunner;

pub fn resolve_x11_window(runner: &impl CommandRunner, kitty_pid: u32) -> CollectorOutcome<u64> {
    let args = vec!["search".into(), "--pid".into(), kitty_pid.to_string()];
    let output = match runner.run("xdotool", &args) {
        Ok(output) => output,
        Err(AdapterError::Missing | AdapterError::Unavailable) => {
            return CollectorOutcome::TransientError
        }
    };
    let windows = output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|window| window.trim().parse::<u64>())
        .collect::<Result<Vec<_>, _>>();
    let Ok(windows) = windows else {
        return CollectorOutcome::TransientError;
    };
    let [window] = windows.as_slice() else {
        return CollectorOutcome::Absent;
    };
    CollectorOutcome::Live(*window)
}
