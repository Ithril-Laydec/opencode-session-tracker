use std::{
    future::Future,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tokio::{
    sync::mpsc::{self, error::TrySendError, Receiver, Sender},
    time::MissedTickBehavior,
};

use crate::{
    actor::{Actor, ActorError, Command, Timestamp},
    snapshot::write_atomic,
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
