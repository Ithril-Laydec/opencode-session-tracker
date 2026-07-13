use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    collectors::{apply_liveness, CollectorOutcome},
    domain::{
        root_color, ActivationResult, BindingId, BindingState, Color, DomainReducer, Location,
        ObservationResult, ProcessIdentity, PublisherSource, SemanticItem, SemanticStatus,
    },
    ipc::{GoodbyePayload, InventoryPayload, InventoryStatus, PublisherEnvelope, PublisherKind},
    snapshot::{Slot, Snapshot},
    store::{DisplayMetadata, SemanticRecord, Store, StoreError},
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
    InventoryDue,
    Tick,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InventoryRequest {
    pub binding: BindingId,
    pub source: PublisherSource,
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
    pending: Vec<PendingAssociation>,
    active_sources: Vec<InventoryRequest>,
    inventory_due: Vec<InventoryRequest>,
}

#[derive(Clone)]
struct PendingAssociation {
    binding: BindingId,
    source: PublisherSource,
    profile: String,
    cwd: String,
}

impl Actor {
    pub fn new(store: Store, daemon_generation: impl Into<String>) -> Self {
        Self {
            store,
            reducer: DomainReducer::default(),
            daemon_generation: daemon_generation.into(),
            bindings: Vec::new(),
            pending: Vec::new(),
            active_sources: Vec::new(),
            inventory_due: Vec::new(),
        }
    }

    pub fn restore(store: Store, daemon_generation: impl Into<String>) -> Result<Self, ActorError> {
        let pending = store
            .active_associations()?
            .into_iter()
            .map(|association| PendingAssociation {
                binding: association.binding,
                source: association.source,
                profile: association.profile,
                cwd: association.cwd,
            })
            .collect();
        Ok(Self {
            store,
            reducer: DomainReducer::default(),
            daemon_generation: daemon_generation.into(),
            bindings: Vec::new(),
            pending,
            active_sources: Vec::new(),
            inventory_due: Vec::new(),
        })
    }

    pub fn handle(&mut self, command: Command, now: Timestamp) -> Result<(), ActorError> {
        match command {
            Command::Publisher(message) => self.handle_publisher(message, now),
            Command::Liveness { binding, outcome } => {
                if let Some(index) = self
                    .pending
                    .iter()
                    .rposition(|pending| pending.binding == binding)
                {
                    return self.validate_pending(index, outcome, now);
                }
                apply_liveness(
                    &mut self.reducer,
                    &mut self.store,
                    &binding,
                    now.monotonic_seconds,
                    now.unix_ms,
                    outcome.clone(),
                )?;
                match outcome {
                    CollectorOutcome::Live(location)
                        if self.reducer.state(&binding) == Some(BindingState::Active) =>
                    {
                        self.store.set_binding_location(&binding, &location)?;
                    }
                    CollectorOutcome::Absent
                        if self.reducer.state(&binding) == Some(BindingState::Dead) =>
                    {
                        self.store.set_binding_state(&binding, BindingState::Dead)?;
                    }
                    CollectorOutcome::Live(_)
                    | CollectorOutcome::Absent
                    | CollectorOutcome::TransientError => {}
                }
                Ok(())
            }
            Command::InventoryDue => {
                for association in &self.active_sources {
                    if self.reducer.state(&association.binding) == Some(BindingState::Active)
                        && !self.inventory_due.contains(association)
                    {
                        self.inventory_due.push(association.clone());
                    }
                }
                Ok(())
            }
            Command::Tick => {
                self.reducer.expire_liveness(now.monotonic_seconds);
                for binding in &self.bindings {
                    if self.reducer.state(binding) == Some(BindingState::Dead) {
                        self.store.set_binding_state(binding, BindingState::Dead)?;
                    }
                }
                self.inventory_due.retain(|association| {
                    self.reducer.state(&association.binding) == Some(BindingState::Active)
                });
                Ok(())
            }
        }
    }

    pub fn projection(&mut self, now: Timestamp) -> Result<Snapshot, ActorError> {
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
        let material_hash = canonical_slot_hash(&slots);
        let state = self.store.projection_state()?;
        let revision = if state.material_hash == material_hash {
            state.revision
        } else {
            let revision = state.revision.checked_add(1).unwrap_or(state.revision);
            self.store.commit_projection(revision, &material_hash)?;
            revision
        };
        Ok(Snapshot {
            daemon_generation: self.daemon_generation.clone(),
            revision,
            generated_at_unix_ms: now.unix_ms,
            slots,
        })
    }

    pub fn list_priority(
        &self,
        project: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<Vec<crate::rpc::SessionRow>, ActorError> {
        self.store.list_priority(project, cwd).map_err(Into::into)
    }

    pub fn persisted_revision(&self) -> Result<u64, ActorError> {
        self.store
            .projection_state()
            .map(|state| state.revision)
            .map_err(Into::into)
    }

    pub fn active_bindings(&self) -> Vec<BindingId> {
        self.bindings
            .iter()
            .filter(|binding| self.reducer.state(binding) == Some(BindingState::Active))
            .cloned()
            .collect()
    }

    pub fn liveness_candidates(&self) -> Vec<BindingId> {
        let mut candidates = self.active_bindings();
        for pending in &self.pending {
            if !candidates.contains(&pending.binding) {
                candidates.push(pending.binding.clone());
            }
        }
        candidates
    }

    pub fn inventory_requests(&self) -> &[InventoryRequest] {
        &self.inventory_due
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
                self.remember_pending(PendingAssociation {
                    binding,
                    source,
                    profile: message.profile,
                    cwd: message.cwd,
                });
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
                let records = inventory
                    .sessions
                    .iter()
                    .map(|session| SemanticRecord {
                        session_id: &session.id,
                        parent_session_id: session.parent_id.as_deref(),
                        status: inventory_status_name(&session.status),
                        pending_permission: inventory.pending_permissions.contains(&session.id),
                        pending_question: inventory.pending_questions.contains(&session.id),
                        profile: &message.profile,
                        cwd: session.cwd.as_deref().unwrap_or(&message.cwd),
                        display: DisplayMetadata {
                            title: session.title.as_deref(),
                            project: session.project.as_deref(),
                            branch: session.branch.as_deref(),
                            cost: session.cost,
                        },
                    })
                    .collect::<Vec<_>>();
                let result = self.reducer.accept_inventory(
                    &binding,
                    source.clone(),
                    message.publisher.seq,
                    root_color(&items, &binding.session_id),
                    now.monotonic_seconds,
                );
                if result == ObservationResult::StaleSource {
                    return Err(ActorError::StaleSource);
                }
                if result == ObservationResult::Accepted {
                    self.store.replace_inventory(
                        &binding,
                        &source,
                        message.publisher.seq,
                        &records,
                        now.unix_ms,
                    )?;
                    self.inventory_due
                        .retain(|request| request.binding != binding || request.source != source);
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
                self.store.set_restore_eligible(&binding, false)?;
            }
        }
        Ok(())
    }

    fn remember_pending(&mut self, association: PendingAssociation) {
        self.pending.retain(|pending| {
            pending.binding != association.binding || pending.source == association.source
        });
        if let Some(existing) = self.pending.iter_mut().find(|pending| {
            pending.binding == association.binding && pending.source == association.source
        }) {
            *existing = association;
        } else {
            self.pending.push(association);
        }
    }

    fn validate_pending(
        &mut self,
        index: usize,
        outcome: CollectorOutcome<Location>,
        now: Timestamp,
    ) -> Result<(), ActorError> {
        match outcome {
            CollectorOutcome::TransientError => Ok(()),
            CollectorOutcome::Absent => {
                let association = self.pending.remove(index);
                self.store
                    .set_binding_state(&association.binding, BindingState::Dead)?;
                Ok(())
            }
            CollectorOutcome::Live(location) => {
                let association = self.pending[index].clone();
                if self.store.binding_is_revoked(&association.binding)? {
                    self.pending.remove(index);
                    return Err(ActorError::StaleSource);
                }
                if self.reducer.activate(
                    association.binding.clone(),
                    association.source.clone(),
                    now.monotonic_seconds,
                ) == ActivationResult::Revoked
                {
                    self.pending.remove(index);
                    return Err(ActorError::StaleSource);
                }
                self.store
                    .ensure_session(&association.binding.session_id, now.unix_ms)?;
                self.store.set_session_context(
                    &association.binding.session_id,
                    &association.profile,
                    &association.cwd,
                    now.unix_ms,
                )?;
                self.store.activate_binding(
                    &association.binding,
                    &association.source,
                    now.unix_ms,
                )?;
                apply_liveness(
                    &mut self.reducer,
                    &mut self.store,
                    &association.binding,
                    now.monotonic_seconds,
                    now.unix_ms,
                    CollectorOutcome::Live(location.clone()),
                )?;
                self.store
                    .set_binding_location(&association.binding, &location)?;
                let active = InventoryRequest {
                    binding: association.binding.clone(),
                    source: association.source.clone(),
                };
                if !self.bindings.contains(&association.binding) {
                    self.bindings.push(association.binding);
                }
                if let Some(existing) = self
                    .active_sources
                    .iter_mut()
                    .find(|existing| existing.binding == active.binding)
                {
                    *existing = active;
                } else {
                    self.active_sources.push(active);
                }
                self.pending.remove(index);
                Ok(())
            }
        }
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

fn inventory_status_name(status: &InventoryStatus) -> &'static str {
    match status {
        InventoryStatus::Idle => "idle",
        InventoryStatus::Busy => "busy",
        InventoryStatus::Retry => "retry",
        InventoryStatus::Other => "other",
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

fn canonical_slot_hash(slots: &BTreeMap<String, Slot>) -> String {
    let mut material = String::new();
    for (slot, value) in slots {
        let color = match value.color {
            Color::Permission => "permission",
            Color::Idle => "idle",
            Color::Busy => "busy",
            Color::Unknown => "unknown",
        };
        material.push_str(slot);
        material.push(':');
        material.push_str(color);
        material.push(':');
        material.push_str(if value.degraded { "true" } else { "false" });
        material.push(';');
    }
    format!("{:x}", Sha256::digest(material.as_bytes()))
}
