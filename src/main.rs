use session_reconciler::{config::Config, service::run_daemon};

#[tokio::main]
async fn main() {
    let result = match Config::from_environment() {
        Ok(config) => run_daemon(config).await,
        Err(error) => {
            eprintln!("session-reconciler configuration error: {error:?}");
            return;
        }
    };
    if let Err(error) = result {
        eprintln!("session-reconciler stopped: {error:?}");
    }
}
