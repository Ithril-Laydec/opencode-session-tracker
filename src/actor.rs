use std::collections::BTreeMap;

use serde_json::Value;

use crate::{
    collectors::{apply_liveness, CollectorOutcome},
    domain::{
        root_color, ActivationResult, BindingId, Color, DomainReducer, Location, ObservationResult,
        ProcessIdentity, PublisherSource, SemanticItem, SemanticStatus,
    },
    ipc::{GoodbyePayload, InventoryPayload, InventoryStatus, PublisherEnvelope, PublisherKind},
    snapshot::{Slot, Snapshot},
    store::{Store, StoreError},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timestamp {
    pub monotonic_seconds: u64,
    pub unix_ms: i64,
}

pub enum Command {
    Publisher(PublisherEnvelope),
    Liveness {
        binding: BindingId,
        outcome: CollectorOutcome<Location>,
    },
    Tick,
}

#[derive(Debug)]
pub enum ActorError {
    InvalidMessage(String),
    StaleSource,
    Store(StoreError),
}

impl From<StoreError> for ActorError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

pub struct Actor {
    store: Store,
    reducer: DomainReducer,
    daemon_generation: String,
    bindings: Vec<BindingId>,
}

impl Actor {
    pub fn new(store: Store, daemon_generation: impl Into<String>) -> Self {
        Self {
            store,
            reducer: DomainReducer::default(),
            daemon_generation: daemon_generation.into(),
            bindings: Vec::new(),
        }
    }

    pub fn handle(&mut self, command: Command, now: Timestamp) -> Result<(), ActorError> {
        match command {
            Command::Publisher(message) => self.handle_publisher(message, now),
            Command::Liveness { binding, outcome } => {
                apply_liveness(
                    &mut self.reducer,
                    &mut self.store,
                    &binding,
                    now.monotonic_seconds,
                    now.unix_ms,
                    outcome,
                )?;
                Ok(())
            }
            Command::Tick => {
                self.reducer.expire_liveness(now.monotonic_seconds);
                Ok(())
            }
        }
    }

    pub fn projection(&self, now: Timestamp) -> Snapshot {
        let mut slots = BTreeMap::new();
        for binding in &self.bindings {
            let (Some(location), Some(projection)) = (
                self.reducer.location(binding),
                self.reducer.projection(binding, now.monotonic_seconds),
            ) else {
                continue;
            };
            let slot = ((location.workspace - 1) % 10 + 1).to_string();
            slots
                .entry(slot)
                .and_modify(|existing: &mut Slot| {
                    if color_rank(projection.color) > color_rank(existing.color) {
                        existing.color = projection.color;
                    }
                    existing.degraded |= projection.degraded;
                })
                .or_insert(Slot {
                    color: projection.color,
                    degraded: projection.degraded,
                });
        }
        Snapshot {
            daemon_generation: self.daemon_generation.clone(),
            revision: 0,
            generated_at_unix_ms: now.unix_ms,
            slots,
        }
    }

    fn handle_publisher(
        &mut self,
        message: PublisherEnvelope,
        now: Timestamp,
    ) -> Result<(), ActorError> {
        message
            .validate()
            .map_err(|error| ActorError::InvalidMessage(error.message))?;
        let binding = binding_from(&message)?;
        let source = source_from(&message);
        match message.kind {
            PublisherKind::Hello => {
                self.store
                    .ensure_session(&binding.session_id, now.unix_ms)?;
                if self
                    .reducer
                    .activate(binding.clone(), source, now.monotonic_seconds)
                    == ActivationResult::Revoked
                {
                    return Err(ActorError::StaleSource);
                }
                if !self.bindings.contains(&binding) {
                    self.bindings.push(binding);
                }
            }
            PublisherKind::Event => {
                if self
                    .reducer
                    .accept_event(&binding, source, message.publisher.seq)
                    == ObservationResult::StaleSource
                {
                    return Err(ActorError::StaleSource);
                }
            }
            PublisherKind::Inventory => {
                let inventory: InventoryPayload =
                    decode_payload(&message.payload, "invalid inventory payload")?;
                let items = inventory
                    .sessions
                    .iter()
                    .map(|session| {
                        SemanticItem::new(
                            &session.id,
                            session.parent_id.as_deref(),
                            semantic_status(&session.status),
                            inventory.pending_permissions.contains(&session.id),
                            inventory.pending_questions.contains(&session.id),
                        )
                    })
                    .collect::<Vec<_>>();
                let result = self.reducer.accept_inventory(
                    &binding,
                    source,
                    message.publisher.seq,
                    root_color(&items, &binding.session_id),
                    now.monotonic_seconds,
                );
                if result == ObservationResult::StaleSource {
                    return Err(ActorError::StaleSource);
                }
            }
            PublisherKind::Goodbye => {
                let _: GoodbyePayload =
                    decode_payload(&message.payload, "invalid goodbye payload")?;
                if self
                    .reducer
                    .goodbye(&binding, source, message.publisher.seq)
                    == ObservationResult::StaleSource
                {
                    return Err(ActorError::StaleSource);
                }
            }
        }
        Ok(())
    }
}

fn decode_payload<T: serde::de::DeserializeOwned>(
    payload: &Value,
    message: &str,
) -> Result<T, ActorError> {
    serde_json::from_value(payload.clone()).map_err(|_| ActorError::InvalidMessage(message.into()))
}

fn binding_from(message: &PublisherEnvelope) -> Result<BindingId, ActorError> {
    let kitty = message
        .kitty
        .as_ref()
        .ok_or_else(|| ActorError::InvalidMessage("publisher has no Kitty incarnation".into()))?;
    Ok(BindingId::new(
        &message.session_id,
        ProcessIdentity::new(
            &message.opencode.boot_id,
            message.opencode.pid,
            message.opencode.starttime_ticks,
        ),
        ProcessIdentity::new(&kitty.boot_id, kitty.pid, kitty.starttime_ticks),
    ))
}

fn source_from(message: &PublisherEnvelope) -> PublisherSource {
    PublisherSource::new(&message.publisher.id, &message.publisher.generation)
}

fn semantic_status(status: &InventoryStatus) -> SemanticStatus {
    match status {
        InventoryStatus::Idle => SemanticStatus::Idle,
        InventoryStatus::Busy | InventoryStatus::Retry => SemanticStatus::Busy,
        InventoryStatus::Other => SemanticStatus::Other,
    }
}

fn color_rank(color: Color) -> u8 {
    match color {
        Color::Permission => 3,
        Color::Idle => 2,
        Color::Busy => 1,
        Color::Unknown => 0,
    }
}
