use std::{
    future::Future,
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::json;
use tokio::{
    sync::mpsc::{self, error::TrySendError, Receiver, Sender},
    time::MissedTickBehavior,
};

use crate::{
    actor::{Actor, ActorError, Command, Timestamp},
    config::{fresh_generation, Config},
    ipc::{IpcConfig, IpcServer, PublisherGate},
    rpc::ReplyEnvelope,
    snapshot::write_atomic,
    store::{Store, StoreError},
};

pub const ACTOR_QUEUE_CAPACITY: usize = 1_024;

#[derive(Clone)]
pub struct CommandSender {
    sender: Sender<Command>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueResult {
    Accepted,
    Dropped,
    QueueFull,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReconciliationRequest {
    pub full: bool,
    pub inventory: bool,
    pub liveness: bool,
}

#[derive(Default)]
pub struct ReconciliationSchedule {
    last_tick: Option<u64>,
    last_inventory: Option<u64>,
    last_liveness: Option<u64>,
}

impl ReconciliationSchedule {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn due(&mut self, now: u64) -> ReconciliationRequest {
        let full = self
            .last_tick
            .is_none_or(|last_tick| now.saturating_sub(last_tick) > 2);
        let inventory = full
            || self
                .last_inventory
                .is_none_or(|last_inventory| now.saturating_sub(last_inventory) >= 2);
        let liveness = full
            || self
                .last_liveness
                .is_none_or(|last_liveness| now.saturating_sub(last_liveness) >= 1);
        self.last_tick = Some(now);
        if inventory {
            self.last_inventory = Some(now);
        }
        if liveness {
            self.last_liveness = Some(now);
        }
        ReconciliationRequest {
            full,
            inventory,
            liveness,
        }
    }
}

pub fn command_channel() -> (CommandSender, Receiver<Command>) {
    let (sender, receiver) = mpsc::channel(ACTOR_QUEUE_CAPACITY);
    (CommandSender { sender }, receiver)
}

impl CommandSender {
    pub fn submit_publisher(&self, command: Command) -> QueueResult {
        match self.sender.try_send(command) {
            Ok(()) => QueueResult::Accepted,
            Err(TrySendError::Full(_)) | Err(TrySendError::Closed(_)) => QueueResult::Dropped,
        }
    }

    pub fn submit_request(&self, command: Command) -> QueueResult {
        match self.sender.try_send(command) {
            Ok(()) => QueueResult::Accepted,
            Err(TrySendError::Full(_)) | Err(TrySendError::Closed(_)) => QueueResult::QueueFull,
        }
    }
}

pub trait Clock {
    fn now(&self) -> Timestamp;
}

pub struct SystemClock {
    started: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp {
            monotonic_seconds: self.started.elapsed().as_secs(),
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .try_into()
                .unwrap_or(i64::MAX),
        }
    }
}

pub async fn run_until_shutdown<C, F>(
    mut actor: Actor,
    mut receiver: Receiver<Command>,
    clock: &C,
    snapshot_path: &Path,
    shutdown: F,
) -> Result<(), ServiceError>
where
    C: Clock,
    F: Future<Output = ()>,
{
    let mut schedule = ReconciliationSchedule::new();
    let initial = clock.now();
    let _ = schedule.due(initial.monotonic_seconds);
    actor.handle(Command::Tick, initial)?;
    write_snapshot(&mut actor, snapshot_path, initial)?;

    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            command = receiver.recv() => match command {
                Some(command) => {
                    let now = clock.now();
                    actor.handle(command, now)?;
                    write_snapshot(&mut actor, snapshot_path, now)?;
                }
                None => break,
            },
            _ = tick.tick() => {
                let now = clock.now();
                let _ = schedule.due(now.monotonic_seconds);
                actor.handle(Command::Tick, now)?;
                write_snapshot(&mut actor, snapshot_path, now)?;
            },
        }
    }
    write_snapshot(&mut actor, snapshot_path, clock.now())?;
    Ok(())
}

pub async fn run_daemon_until_shutdown<F>(config: Config, shutdown: F) -> Result<(), ServiceError>
where
    F: Future<Output = ()>,
{
    if let Some(parent) = config.data_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let clock = SystemClock::new();
    let actor = Actor::new(
        Store::open(&config.data_path, clock.now().unix_ms)?,
        fresh_generation(),
    );
    let (sender, receiver) = command_channel();
    let ipc = IpcServer::bind(IpcConfig::for_runtime(&config.runtime_dir))?;
    ipc.set_nonblocking(true)?;
    let running = Arc::new(AtomicBool::new(true));
    let bridge = spawn_publisher_bridge(ipc, sender, Arc::clone(&running));
    let result = run_until_shutdown(actor, receiver, &clock, &config.snapshot_path, shutdown).await;
    finish_bridge(running, bridge)?;
    result
}

#[cfg(unix)]
pub async fn run_daemon(config: Config) -> Result<(), ServiceError> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    run_daemon_until_shutdown(config, async move {
        tokio::select! {
            _ = terminate.recv() => {},
            _ = interrupt.recv() => {},
        }
    })
    .await
}

#[cfg(not(unix))]
pub async fn run_daemon(config: Config) -> Result<(), ServiceError> {
    run_daemon_until_shutdown(config, std::future::pending()).await
}

fn spawn_publisher_bridge(
    ipc: IpcServer,
    sender: CommandSender,
    running: Arc<AtomicBool>,
) -> thread::JoinHandle<io::Result<IpcServer>> {
    thread::spawn(move || {
        let mut publishers = PublisherGate::default();
        while running.load(Ordering::Acquire) {
            match ipc.serve_publisher_with(&mut publishers, |message| {
                let request_id = message.request_id.clone();
                match sender.submit_publisher(Command::Publisher(message)) {
                    QueueResult::Accepted => ReplyEnvelope::accepted(request_id, json!({})),
                    QueueResult::Dropped | QueueResult::QueueFull => ReplyEnvelope::rejected(
                        request_id,
                        "QUEUE_FULL",
                        "publisher command queue is full",
                    ),
                }
            }) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(ipc)
    })
}

fn finish_bridge(
    running: Arc<AtomicBool>,
    bridge: thread::JoinHandle<io::Result<IpcServer>>,
) -> Result<(), ServiceError> {
    running.store(false, Ordering::Release);
    let ipc = bridge
        .join()
        .map_err(|_| ServiceError::Ipc(io::Error::other("publisher bridge panicked")))??;
    ipc.remove_socket()?;
    Ok(())
}

fn write_snapshot(
    actor: &mut Actor,
    snapshot_path: &Path,
    now: Timestamp,
) -> Result<(), ServiceError> {
    let snapshot = actor.projection(now)?;
    write_atomic(snapshot_path, &snapshot)?;
    Ok(())
}

#[derive(Debug)]
pub enum ServiceError {
    Actor(ActorError),
    Snapshot(std::io::Error),
    Store(StoreError),
    Ipc(std::io::Error),
    Signal(std::io::Error),
}

impl From<ActorError> for ServiceError {
    fn from(error: ActorError) -> Self {
        Self::Actor(error)
    }
}

impl From<std::io::Error> for ServiceError {
    fn from(error: std::io::Error) -> Self {
        Self::Snapshot(error)
    }
}

impl From<StoreError> for ServiceError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}
