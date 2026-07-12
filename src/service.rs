use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};

use crate::actor::{Actor, ActorError, Command, Timestamp};

pub const ACTOR_QUEUE_CAPACITY: usize = 1_024;

#[derive(Clone)]
pub struct CommandSender {
    sender: SyncSender<Command>,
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
    let (sender, receiver) = sync_channel(ACTOR_QUEUE_CAPACITY);
    (CommandSender { sender }, receiver)
}

impl CommandSender {
    pub fn submit_publisher(&self, command: Command) -> QueueResult {
        match self.sender.try_send(command) {
            Ok(()) => QueueResult::Accepted,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => QueueResult::Dropped,
        }
    }

    pub fn submit_request(&self, command: Command) -> QueueResult {
        match self.sender.try_send(command) {
            Ok(()) => QueueResult::Accepted,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                QueueResult::QueueFull
            }
        }
    }
}

pub trait Clock {
    fn now(&self) -> Timestamp;
}

pub fn run_command_loop<C: Clock>(
    mut actor: Actor,
    receiver: Receiver<Command>,
    clock: &C,
) -> Result<Actor, ActorError> {
    while let Ok(command) = receiver.recv() {
        actor.handle(command, clock.now())?;
    }
    Ok(actor)
}
