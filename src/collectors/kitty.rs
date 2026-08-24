use crate::collectors::{proc::AdapterError, CollectorOutcome};

pub use crate::collectors::{CommandOutput, CommandRunner};

pub fn resolve_x11_window(runner: &impl CommandRunner, kitty_pid: u32) -> CollectorOutcome<u64> {
    let args = vec!["search".into(), "--pid".into(), kitty_pid.to_string()];
    let output = match runner.run("xdotool", &args) {
        Ok(output) => output,
        Err(AdapterError::Missing | AdapterError::Unavailable) => {
            return CollectorOutcome::TransientError
        }
    };
    if output.status == Some(1) {
        if is_x11_failure(&output.stderr) {
            return CollectorOutcome::TransientError;
        }
        return if output.stdout.trim().is_empty() && output.stderr.trim().is_empty() {
            CollectorOutcome::Absent
        } else {
            CollectorOutcome::TransientError
        };
    }
    if output.status != Some(0) {
        return CollectorOutcome::TransientError;
    }
    let windows = output
        .stdout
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

fn is_x11_failure(stderr: &str) -> bool {
    let diagnostic = stderr.to_ascii_lowercase();
    [
        "can't open display",
        "cannot open display",
        "failed to open display",
        "failed creating new xdo instance",
        "no protocol specified",
        "authorization required",
        "authentication",
        "xauthority",
    ]
    .iter()
    .any(|evidence| diagnostic.contains(evidence))
}
