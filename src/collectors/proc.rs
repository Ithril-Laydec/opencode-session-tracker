use std::{fs, io};

use crate::{collectors::CollectorOutcome, domain::ProcessIdentity};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdapterError {
    Missing,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessKind {
    OpenCode,
    Kitty,
}

pub trait ProcAdapter {
    fn boot_id(&self) -> Result<String, AdapterError>;
    fn stat(&self, pid: u32) -> Result<String, AdapterError>;
    fn cmdline(&self, pid: u32) -> Result<Vec<u8>, AdapterError>;
}

pub struct LinuxProc;

impl ProcAdapter for LinuxProc {
    fn boot_id(&self) -> Result<String, AdapterError> {
        read_string("/proc/sys/kernel/random/boot_id")
    }

    fn stat(&self, pid: u32) -> Result<String, AdapterError> {
        read_string(format!("/proc/{pid}/stat"))
    }

    fn cmdline(&self, pid: u32) -> Result<Vec<u8>, AdapterError> {
        fs::read(format!("/proc/{pid}/cmdline")).map_err(map_io_error)
    }
}

pub fn read_expected_process(
    proc: &impl ProcAdapter,
    expected: &ProcessIdentity,
    kind: ProcessKind,
) -> CollectorOutcome<ProcessIdentity> {
    let boot_id = match proc.boot_id() {
        Ok(boot_id) => boot_id.trim().to_owned(),
        Err(_) => return CollectorOutcome::TransientError,
    };
    let stat = match proc.stat(expected.pid) {
        Ok(stat) => stat,
        Err(AdapterError::Missing) => return CollectorOutcome::Absent,
        Err(AdapterError::Unavailable) => return CollectorOutcome::TransientError,
    };
    let (pid, comm, starttime_ticks) = match parse_stat(&stat) {
        Some(stat) => stat,
        None => return CollectorOutcome::TransientError,
    };
    if pid != expected.pid {
        return CollectorOutcome::Absent;
    }
    let actual = ProcessIdentity::new(boot_id, pid, starttime_ticks);
    if actual != *expected {
        return CollectorOutcome::Absent;
    }
    let has_expected_program = match kind {
        ProcessKind::Kitty => comm == "kitty",
        ProcessKind::OpenCode => match proc.cmdline(expected.pid) {
            Ok(cmdline) => cmdline
                .split(|byte| *byte == b'\0')
                .filter_map(|part| std::str::from_utf8(part).ok())
                .any(|part| part.rsplit('/').next() == Some("opencode")),
            Err(AdapterError::Missing) => false,
            Err(AdapterError::Unavailable) => return CollectorOutcome::TransientError,
        },
    };
    if has_expected_program {
        CollectorOutcome::Live(actual)
    } else {
        CollectorOutcome::Absent
    }
}

fn parse_stat(stat: &str) -> Option<(u32, &str, u64)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let pid = stat[..open].trim().parse().ok()?;
    let comm = stat.get(open + 1..close)?;
    let starttime_ticks = stat
        .get(close + 1..)?
        .split_ascii_whitespace()
        .nth(19)?
        .parse()
        .ok()?;
    Some((pid, comm, starttime_ticks))
}

fn read_string(path: impl AsRef<std::path::Path>) -> Result<String, AdapterError> {
    fs::read_to_string(path).map_err(map_io_error)
}

fn map_io_error(error: io::Error) -> AdapterError {
    if error.kind() == io::ErrorKind::NotFound {
        AdapterError::Missing
    } else {
        AdapterError::Unavailable
    }
}
