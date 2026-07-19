use std::{
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

use session_reconciler::{
    config::{Config, ConfigError, ImportConfig},
    import::{
        import_cutover_backfill_from_paths, read_parent_snapshot, ImportError, SystemBackoffSleeper,
    },
    rpc::paging_v1_capabilities,
    service::{run_daemon, ServiceError},
    store::{Store, StoreError},
};

const USAGE: &str = "Usage: session-reconciler <daemon|import|help|artifact-info>";

#[tokio::main]
async fn main() -> ExitCode {
    match command_from_environment() {
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::ArtifactInfo) => {
            print_artifact_info();
            ExitCode::SUCCESS
        }
        Ok(Command::Daemon) => exit_code_for(run_daemon_from_environment().await),
        Ok(Command::Import) => exit_code_for(run_import_from_environment()),
        Err(error) => {
            eprintln!("session-reconciler: {error}\n{USAGE}");
            ExitCode::from(64)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Command {
    Daemon,
    Import,
    Help,
    ArtifactInfo,
}

fn command_from_environment() -> Result<Command, String> {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    match arguments.as_slice() {
        [command] if command == "daemon" => Ok(Command::Daemon),
        [command] if command == "import" => Ok(Command::Import),
        [command] if matches!(command.as_str(), "--help" | "-h" | "help") => Ok(Command::Help),
        [command] if command == "artifact-info" => Ok(Command::ArtifactInfo),
        [] => Err("missing command".into()),
        [command] => Err(format!("unknown command: {command}")),
        _ => Err("exactly one command is required".into()),
    }
}

fn print_artifact_info() {
    let capabilities = paging_v1_capabilities();
    println!("session-reconciler version={}", env!("CARGO_PKG_VERSION"));
    println!("cli=daemon,import,help,artifact-info");
    println!("paging_v1.operations={}", capabilities.operations.join(","));
    println!("paging_v1.default_limit={}", capabilities.default_limit);
    println!("paging_v1.max_limit={}", capabilities.max_limit);
    println!("paging_v1.max_reply_bytes={}", capabilities.max_reply_bytes);
}

async fn run_daemon_from_environment() -> Result<(), StartupError> {
    let config = Config::from_environment().map_err(StartupError::Configuration)?;
    run_daemon(config).await.map_err(StartupError::Daemon)
}

fn run_import_from_environment() -> Result<(), StartupError> {
    let config = ImportConfig::from_environment().map_err(StartupError::Configuration)?;
    if let Some(parent) = config.data_path.parent() {
        std::fs::create_dir_all(parent).map_err(StartupError::ImportIo)?;
    }
    let now_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX);
    let mut store =
        if Store::requires_parent_repair(&config.data_path).map_err(StartupError::Store)? {
            let snapshot = read_parent_snapshot(&config.opencode_data_path)
                .map_err(|error| StartupError::Import(ImportError::OpenCode(error)))?;
            Store::open_with_parent_snapshot(&config.data_path, now_unix_ms, &snapshot)
                .map_err(StartupError::Store)?
        } else {
            Store::open(&config.data_path, now_unix_ms).map_err(StartupError::Store)?
        };
    import_cutover_backfill_from_paths(
        &mut store,
        &config.legacy_data_path,
        &config.opencode_data_path,
        &mut SystemBackoffSleeper,
        now_unix_ms,
    )
    .map_err(StartupError::Import)?;
    Ok(())
}

#[derive(Debug)]
enum StartupError {
    Configuration(ConfigError),
    Daemon(ServiceError),
    Import(ImportError),
    ImportIo(std::io::Error),
    Store(StoreError),
}

fn exit_code_for(result: Result<(), StartupError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(StartupError::Configuration(error)) => {
            eprintln!("session-reconciler configuration error: {error:?}");
            ExitCode::FAILURE
        }
        Err(StartupError::Daemon(error)) => {
            eprintln!("session-reconciler stopped: {error:?}");
            ExitCode::FAILURE
        }
        Err(StartupError::Import(error)) => {
            eprintln!("session-reconciler import failed: {error:?}");
            ExitCode::FAILURE
        }
        Err(StartupError::ImportIo(error)) => {
            eprintln!("session-reconciler import failed: {error}");
            ExitCode::FAILURE
        }
        Err(StartupError::Store(error)) => {
            eprintln!("session-reconciler import failed: {error:?}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::ExitCode;

    use super::exit_code_for;

    #[test]
    fn clean_daemon_shutdown_maps_to_a_success_exit_code() {
        assert_eq!(exit_code_for(Ok(())), ExitCode::SUCCESS);
    }
}
