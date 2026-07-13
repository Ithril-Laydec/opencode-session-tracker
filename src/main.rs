use std::process::ExitCode;

use session_reconciler::{
    config::{Config, ConfigError},
    service::{run_daemon, ServiceError},
};

#[tokio::main]
async fn main() -> ExitCode {
    exit_code_for(run_from_environment().await)
}

async fn run_from_environment() -> Result<(), StartupError> {
    let config = Config::from_environment().map_err(StartupError::Configuration)?;
    run_daemon(config).await.map_err(StartupError::Daemon)
}

#[derive(Debug)]
enum StartupError {
    Configuration(ConfigError),
    Daemon(ServiceError),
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
