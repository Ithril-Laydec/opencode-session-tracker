use std::collections::HashMap;
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ProcessIdentity {
    pub boot_id: String,
    pub pid: u32,
    pub starttime_ticks: u64,
}
impl ProcessIdentity {
    pub fn new(boot_id: impl Into<String>, pid: u32, starttime_ticks: u64) -> Self {
        Self {
            boot_id: boot_id.into(),
            pid,
            starttime_ticks,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SemanticStatus {
    Idle,
    Busy,
    Other,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Color {
    Permission,
    Idle,
    Busy,
    Unknown,
}
impl Color {
    fn rank(self) -> u8 {
        match self {
            Self::Permission => 3,
            Self::Idle => 2,
            Self::Busy => 1,
            Self::Unknown => 0,
        }
    }
}
const SEMANTIC_FRESHNESS_SECONDS: u64 = 5;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SemanticProjection {
    pub color: Color,
    pub degraded: bool,
}
impl SemanticProjection {
    pub fn new(color: Color, degraded: bool) -> Self {
        Self { color, degraded }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SemanticConfirmation {
    color: Option<Color>,
    confirmed_at: u64,
}

impl SemanticConfirmation {
    pub fn at(color: Option<Color>, confirmed_at: u64) -> Self {
        Self {
            color,
            confirmed_at,
        }
    }

    pub fn project(self, now: u64) -> SemanticProjection {
        match self.color {
            Some(color) if now.saturating_sub(self.confirmed_at) < SEMANTIC_FRESHNESS_SECONDS => {
                SemanticProjection::new(color, false)
            }
            Some(color) => SemanticProjection::new(color, true),
            None => SemanticProjection::new(Color::Unknown, true),
        }
    }
}

const LIVENESS_TIMEOUT_SECONDS: u64 = 30;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BindingId {
    pub session_id: String,
    pub opencode: ProcessIdentity,
    pub kitty: ProcessIdentity,
}

impl BindingId {
    pub fn new(
        session_id: impl Into<String>,
        opencode: ProcessIdentity,
        kitty: ProcessIdentity,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            opencode,
            kitty,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingState {
    Active,
    Superseded,
    Dead,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Location {
    pub workspace: u32,
    pub monitor: String,
    pub x11_window: Option<u64>,
    pub i3_mark: Option<String>,
}

impl Location {
    pub fn new(workspace: u32, monitor: impl Into<String>) -> Self {
        Self {
            workspace,
            monitor: monitor.into(),
            x11_window: None,
            i3_mark: None,
        }
    }

    pub fn with_target(
        workspace: u32,
        monitor: impl Into<String>,
        x11_window: u64,
        i3_mark: impl Into<String>,
    ) -> Self {
        Self {
            workspace,
            monitor: monitor.into(),
            x11_window: Some(x11_window),
            i3_mark: Some(i3_mark.into()),
        }
    }
}

#[derive(Clone, Debug)]
struct Binding {
    id: BindingId,
    owner: PublisherSource,
    state: BindingState,
    last_liveness_ok: u64,
    semantic: SemanticConfirmation,
    restore_eligible: bool,
    location: Option<Location>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PublisherSource {
    pub id: String,
    pub generation: String,
}

impl PublisherSource {
    pub fn new(id: impl Into<String>, generation: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            generation: generation.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationResult {
    Accepted,
    Duplicate,
    StaleSource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivationResult {
    Accepted,
    Revoked,
}

#[derive(Default)]
pub struct DomainReducer {
    bindings: Vec<Binding>,
    publisher_sequences: HashMap<PublisherSource, u64>,
}

impl DomainReducer {
    pub fn activate(
        &mut self,
        id: BindingId,
        owner: PublisherSource,
        now: u64,
    ) -> ActivationResult {
        if self.is_revoked_association(&id) {
            return ActivationResult::Revoked;
        }
        if let Some(binding) = self.bindings.iter_mut().find(|binding| {
            binding.id == id && binding.owner == owner && binding.state == BindingState::Active
        }) {
            binding.last_liveness_ok = now;
            return ActivationResult::Accepted;
        }
        for binding in &mut self.bindings {
            if binding.state == BindingState::Active
                && (binding.id.kitty == id.kitty
                    || binding.id.opencode == id.opencode
                    || binding.id.session_id == id.session_id)
            {
                binding.state = BindingState::Superseded;
                binding.restore_eligible = false;
            }
        }
        self.bindings.push(Binding {
            id,
            owner,
            state: BindingState::Active,
            last_liveness_ok: now,
            semantic: SemanticConfirmation::at(None, now),
            restore_eligible: true,
            location: None,
        });
        ActivationResult::Accepted
    }

    pub fn state(&self, id: &BindingId) -> Option<BindingState> {
        self.bindings
            .iter()
            .rev()
            .find(|binding| binding.id == *id)
            .map(|binding| binding.state)
    }

    pub fn report_liveness(&mut self, id: &BindingId, now: u64, is_live: bool) {
        let Some(binding) = self.active_binding_mut(id) else {
            return;
        };
        if is_live {
            binding.last_liveness_ok = now;
        } else {
            binding.state = BindingState::Dead;
        }
    }

    pub fn report_liveness_at_location(
        &mut self,
        id: &BindingId,
        now: u64,
        location: Location,
    ) -> bool {
        let Some(binding) = self.active_binding_mut(id) else {
            return false;
        };
        binding.last_liveness_ok = now;
        binding.location = Some(location);
        true
    }

    pub fn expire_liveness(&mut self, now: u64) {
        for binding in &mut self.bindings {
            if binding.state == BindingState::Active
                && now.saturating_sub(binding.last_liveness_ok) >= LIVENESS_TIMEOUT_SECONDS
            {
                binding.state = BindingState::Dead;
            }
        }
    }

    pub fn accept_event(
        &mut self,
        id: &BindingId,
        source: PublisherSource,
        sequence: u64,
    ) -> ObservationResult {
        if self.owned_active_binding_index(id, &source).is_none() {
            return ObservationResult::StaleSource;
        }
        self.accept_sequence(source, sequence)
    }

    pub fn can_accept_event(
        &self,
        id: &BindingId,
        source: &PublisherSource,
        sequence: u64,
    ) -> bool {
        self.owned_active_binding_index(id, source)
            .is_some_and(|_| {
                self.publisher_sequences
                    .get(source)
                    .is_none_or(|greatest| sequence > *greatest)
            })
    }

    pub fn accept_inventory(
        &mut self,
        id: &BindingId,
        source: PublisherSource,
        sequence: u64,
        color: Color,
        now: u64,
    ) -> ObservationResult {
        let Some(binding_index) = self.owned_active_binding_index(id, &source) else {
            return ObservationResult::StaleSource;
        };
        if self.accept_sequence(source, sequence) != ObservationResult::Accepted {
            return ObservationResult::Duplicate;
        }
        self.bindings[binding_index].semantic = SemanticConfirmation::at(Some(color), now);
        ObservationResult::Accepted
    }

    pub fn projection(&self, id: &BindingId, now: u64) -> Option<SemanticProjection> {
        self.bindings
            .iter()
            .rev()
            .find(|binding| binding.id == *id && binding.state == BindingState::Active)
            .map(|binding| binding.semantic.project(now))
    }

    pub fn update_location(
        &mut self,
        id: &BindingId,
        source: PublisherSource,
        sequence: u64,
        location: Location,
    ) -> ObservationResult {
        let Some(binding_index) = self.owned_active_binding_index(id, &source) else {
            return ObservationResult::StaleSource;
        };
        if self.accept_sequence(source, sequence) != ObservationResult::Accepted {
            return ObservationResult::Duplicate;
        }
        self.bindings[binding_index].location = Some(location);
        ObservationResult::Accepted
    }

    pub fn location(&self, id: &BindingId) -> Option<Location> {
        self.bindings
            .iter()
            .rev()
            .find(|binding| binding.id == *id)
            .and_then(|binding| binding.location.clone())
    }

    pub fn restore_eligible(&self, id: &BindingId) -> bool {
        self.bindings
            .iter()
            .rev()
            .find(|binding| binding.id == *id)
            .is_some_and(|binding| binding.restore_eligible)
    }

    pub fn goodbye(
        &mut self,
        id: &BindingId,
        source: PublisherSource,
        sequence: u64,
    ) -> ObservationResult {
        let Some(binding_index) = self.owned_active_binding_index(id, &source) else {
            return ObservationResult::StaleSource;
        };
        if self.accept_sequence(source, sequence) != ObservationResult::Accepted {
            return ObservationResult::Duplicate;
        }
        self.bindings[binding_index].restore_eligible = false;
        ObservationResult::Accepted
    }

    pub fn can_accept_goodbye(
        &self,
        id: &BindingId,
        source: &PublisherSource,
        sequence: u64,
    ) -> bool {
        self.can_accept_event(id, source, sequence)
    }

    fn accept_sequence(&mut self, source: PublisherSource, sequence: u64) -> ObservationResult {
        let greatest = self.publisher_sequences.entry(source).or_default();
        if sequence <= *greatest {
            ObservationResult::Duplicate
        } else {
            *greatest = sequence;
            ObservationResult::Accepted
        }
    }

    fn active_binding_mut(&mut self, id: &BindingId) -> Option<&mut Binding> {
        self.bindings
            .iter_mut()
            .rev()
            .find(|binding| binding.id == *id && binding.state == BindingState::Active)
    }

    fn owned_active_binding_index(
        &self,
        id: &BindingId,
        source: &PublisherSource,
    ) -> Option<usize> {
        self.bindings.iter().rposition(|binding| {
            binding.id == *id && binding.owner == *source && binding.state == BindingState::Active
        })
    }

    fn is_revoked_association(&self, id: &BindingId) -> bool {
        // Superseded bindings are reducer-lifetime tombstones keyed by full BindingId.
        self.bindings
            .iter()
            .any(|binding| binding.id == *id && binding.state == BindingState::Superseded)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticItem {
    pub session_id: String,
    pub parent_id: Option<String>,
    pub status: SemanticStatus,
    pub pending_permission: bool,
    pub pending_question: bool,
}

impl SemanticItem {
    pub fn new(
        session_id: impl Into<String>,
        parent_id: Option<&str>,
        status: SemanticStatus,
        pending_permission: bool,
        pending_question: bool,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            parent_id: parent_id.map(str::to_owned),
            status,
            pending_permission,
            pending_question,
        }
    }

    fn color(&self) -> Color {
        if self.pending_permission || self.pending_question {
            Color::Permission
        } else {
            match self.status {
                SemanticStatus::Idle => Color::Idle,
                SemanticStatus::Busy => Color::Busy,
                SemanticStatus::Other => Color::Unknown,
            }
        }
    }
}

pub fn root_color(items: &[SemanticItem], root_id: &str) -> Color {
    items
        .iter()
        .filter(|item| belongs_to_root(item, root_id, items))
        .map(SemanticItem::color)
        .max_by_key(|color| color.rank())
        .unwrap_or(Color::Unknown)
}

fn belongs_to_root(item: &SemanticItem, root_id: &str, items: &[SemanticItem]) -> bool {
    if item.session_id == root_id {
        return true;
    }

    let mut current = item;
    for _ in 0..items.len() {
        let Some(parent_id) = &current.parent_id else {
            return false;
        };
        if parent_id == root_id {
            return true;
        }
        let Some(parent) = items
            .iter()
            .find(|candidate| candidate.session_id == *parent_id)
        else {
            return false;
        };
        current = parent;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{
        root_color, ActivationResult, BindingId, BindingState, Color, DomainReducer, Location,
        ObservationResult, ProcessIdentity, PublisherSource, SemanticConfirmation, SemanticItem,
        SemanticProjection, SemanticStatus,
    };

    struct FakeClock {
        now: u64,
    }

    impl FakeClock {
        fn at(now: u64) -> Self {
            Self { now }
        }

        fn advance(&mut self, seconds: u64) {
            self.now += seconds;
        }
    }

    fn binding(session_id: &str, kitty_starttime: u64) -> BindingId {
        BindingId::new(
            session_id,
            ProcessIdentity::new("boot", 10, 100),
            ProcessIdentity::new("boot", 20, kitty_starttime),
        )
    }

    fn source(name: &str) -> PublisherSource {
        PublisherSource::new(name, "generation")
    }

    #[test]
    fn process_identity_requires_boot_pid_and_starttime() {
        let original = ProcessIdentity::new("boot-a", 42, 100);
        let cases = [
            (
                "same incarnation",
                ProcessIdentity::new("boot-a", 42, 100),
                true,
            ),
            (
                "different boot",
                ProcessIdentity::new("boot-b", 42, 100),
                false,
            ),
            (
                "reused pid with new start time",
                ProcessIdentity::new("boot-a", 42, 101),
                false,
            ),
        ];
        for (name, candidate, matches) in cases {
            assert_eq!(original == candidate, matches, "{name}");
        }
    }

    #[test]
    fn root_color_ranks_live_descendants() {
        let cases = [
            (
                "idle outranks busy",
                vec![
                    SemanticItem::new("root", None, SemanticStatus::Busy, false, false),
                    SemanticItem::new("child", Some("root"), SemanticStatus::Idle, false, false),
                ],
                Color::Idle,
            ),
            (
                "permission outranks idle",
                vec![
                    SemanticItem::new("root", None, SemanticStatus::Idle, false, false),
                    SemanticItem::new("child", Some("root"), SemanticStatus::Busy, true, false),
                ],
                Color::Permission,
            ),
            (
                "question outranks busy",
                vec![
                    SemanticItem::new("root", None, SemanticStatus::Busy, false, false),
                    SemanticItem::new("child", Some("root"), SemanticStatus::Idle, false, true),
                ],
                Color::Permission,
            ),
            (
                "unknown is lowest",
                vec![SemanticItem::new(
                    "root",
                    None,
                    SemanticStatus::Other,
                    false,
                    false,
                )],
                Color::Unknown,
            ),
        ];
        for (name, items, expected) in cases {
            assert_eq!(root_color(&items, "root"), expected, "{name}");
        }
    }

    #[test]
    fn semantic_confirmation_degrades_at_five_seconds_without_hiding_liveness() {
        let cases = [
            (
                "fresh confirmation",
                Some(Color::Idle),
                4,
                SemanticProjection::new(Color::Idle, false),
            ),
            (
                "expired confirmation preserves its color",
                Some(Color::Idle),
                5,
                SemanticProjection::new(Color::Idle, true),
            ),
            (
                "no confirmation is degraded unknown",
                None,
                5,
                SemanticProjection::new(Color::Unknown, true),
            ),
        ];
        for (name, color, now, expected) in cases {
            let clock = FakeClock::at(now);
            let confirmation = SemanticConfirmation::at(color, 0);
            assert_eq!(confirmation.project(clock.now), expected, "{name}");
        }
    }

    #[test]
    fn liveness_removal_is_mandatory_at_thirty_seconds_or_on_definitive_failure() {
        let mut clock = FakeClock::at(0);
        let id = binding("ses-live", 200);
        let mut reducer = DomainReducer::default();
        reducer.activate(id.clone(), source("live"), clock.now);
        clock.advance(29);
        reducer.expire_liveness(clock.now);
        assert_eq!(reducer.state(&id), Some(BindingState::Active));
        clock.advance(1);
        reducer.expire_liveness(clock.now);
        assert_eq!(reducer.state(&id), Some(BindingState::Dead));
        let immediate_id = binding("ses-failed", 201);
        reducer.activate(immediate_id.clone(), source("failed"), clock.now);
        reducer.report_liveness(&immediate_id, clock.now, false);
        assert_eq!(reducer.state(&immediate_id), Some(BindingState::Dead));
    }

    #[test]
    fn publisher_sequences_deduplicate_and_inventory_beats_events() {
        let id = binding("ses-source", 300);
        let owner = PublisherSource::new("publisher", "generation");
        let mut reducer = DomainReducer::default();
        reducer.activate(id.clone(), source("publisher"), 0);
        assert_eq!(
            reducer.accept_inventory(&id, owner.clone(), 2, Color::Idle, 0),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.projection(&id, 0),
            Some(SemanticProjection::new(Color::Idle, false))
        );
        assert_eq!(
            reducer.accept_event(&id, owner.clone(), 1),
            ObservationResult::Duplicate
        );
        assert_eq!(
            reducer.accept_event(&id, owner.clone(), 3),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.accept_inventory(&id, owner, 2, Color::Busy, 0),
            ObservationResult::Duplicate
        );
        assert_eq!(
            reducer.projection(&id, 0),
            Some(SemanticProjection::new(Color::Idle, false))
        );
    }

    #[test]
    fn validated_same_kitty_replacement_rejects_every_late_x_message() {
        let x = binding("ses-x", 400);
        let x_owner = PublisherSource::new("x", "first-generation");
        let y = BindingId::new(
            "ses-y",
            ProcessIdentity::new("boot", 11, 101),
            x.kitty.clone(),
        );
        let y_owner = source("y");
        let mut reducer = DomainReducer::default();
        reducer.activate(x.clone(), x_owner.clone(), 0);
        assert_eq!(
            reducer.accept_inventory(&x, x_owner.clone(), 1, Color::Busy, 0,),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.update_location(&x, x_owner.clone(), 2, Location::new(3, "monitor-a")),
            ObservationResult::Accepted
        );
        reducer.activate(y.clone(), y_owner.clone(), 1);
        assert_eq!(reducer.state(&x), Some(BindingState::Superseded));
        assert!(!reducer.restore_eligible(&x));
        assert_eq!(reducer.projection(&x, 1), None);
        assert_eq!(reducer.state(&y), Some(BindingState::Active));
        assert_eq!(
            reducer.accept_inventory(&y, y_owner.clone(), 1, Color::Idle, 1,),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.goodbye(&y, y_owner.clone(), 2),
            ObservationResult::Accepted
        );
        assert!(!reducer.restore_eligible(&y));
        assert_eq!(
            reducer.projection(&y, 1),
            Some(SemanticProjection::new(Color::Idle, false))
        );
        assert_eq!(
            reducer.accept_inventory(
                &x,
                PublisherSource::new("x", "later-generation"),
                99,
                Color::Idle,
                2,
            ),
            ObservationResult::StaleSource
        );
        assert_eq!(
            reducer.update_location(
                &x,
                PublisherSource::new("x", "later-generation"),
                100,
                Location::new(13, "monitor-b"),
            ),
            ObservationResult::StaleSource
        );
        assert_eq!(
            reducer.goodbye(&x, x_owner, 3),
            ObservationResult::StaleSource
        );
        assert_eq!(reducer.location(&x), Some(Location::new(3, "monitor-a")));
    }

    #[test]
    fn superseded_association_cannot_activate_again_but_a_new_incarnation_can() {
        let x = binding("ses-x", 400);
        let y = BindingId::new(
            "ses-y",
            ProcessIdentity::new("boot", 11, 101),
            x.kitty.clone(),
        );
        let y_owner = source("y");
        let mut reducer = DomainReducer::default();

        assert_eq!(
            reducer.activate(x.clone(), source("x"), 0),
            ActivationResult::Accepted
        );
        assert_eq!(
            reducer.activate(y.clone(), y_owner.clone(), 1),
            ActivationResult::Accepted
        );
        assert_eq!(
            reducer.accept_inventory(&y, y_owner.clone(), 1, Color::Idle, 1),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.update_location(&y, y_owner.clone(), 2, Location::new(3, "monitor-a")),
            ObservationResult::Accepted
        );

        assert_eq!(
            reducer.activate(x.clone(), source("x-retry"), 2),
            ActivationResult::Revoked
        );
        assert_eq!(reducer.state(&y), Some(BindingState::Active));
        assert!(reducer.restore_eligible(&y));
        assert_eq!(
            reducer.projection(&y, 2),
            Some(SemanticProjection::new(Color::Idle, false))
        );
        assert_eq!(reducer.location(&y), Some(Location::new(3, "monitor-a")));

        let new_x = BindingId::new(
            "ses-x",
            ProcessIdentity::new("boot", 10, 101),
            ProcessIdentity::new("boot", 20, 401),
        );
        assert_eq!(
            reducer.activate(new_x.clone(), source("x-fresh"), 3),
            ActivationResult::Accepted
        );
        assert_eq!(reducer.state(&new_x), Some(BindingState::Active));
    }

    #[test]
    fn same_opencode_with_a_different_kitty_supersedes_the_old_binding() {
        let x = binding("ses-x", 500);
        let y = BindingId::new(
            "ses-y",
            x.opencode.clone(),
            ProcessIdentity::new("boot", 21, 501),
        );
        let mut reducer = DomainReducer::default();
        reducer.activate(x.clone(), source("x"), 0);
        reducer.activate(y.clone(), source("y"), 1);
        assert_eq!(reducer.state(&x), Some(BindingState::Superseded));
        assert_eq!(reducer.state(&y), Some(BindingState::Active));
        assert_eq!(
            reducer.accept_event(&x, source("x"), 1),
            ObservationResult::StaleSource
        );
    }

    #[test]
    fn same_session_with_different_processes_supersedes_the_old_binding() {
        let x = binding("ses-shared", 510);
        let y = BindingId::new(
            "ses-shared",
            ProcessIdentity::new("boot", 11, 101),
            ProcessIdentity::new("boot", 21, 511),
        );
        let mut reducer = DomainReducer::default();
        reducer.activate(x.clone(), source("x"), 0);
        reducer.activate(y.clone(), source("y"), 1);
        assert_eq!(reducer.state(&x), Some(BindingState::Superseded));
        assert_eq!(reducer.state(&y), Some(BindingState::Active));
    }

    #[test]
    fn successful_liveness_revalidation_resets_the_removal_deadline() {
        let id = binding("ses-revalidated", 515);
        let mut clock = FakeClock::at(0);
        let mut reducer = DomainReducer::default();
        reducer.activate(id.clone(), source("live"), clock.now);
        clock.advance(29);
        reducer.report_liveness(&id, clock.now, true);
        clock.advance(29);
        reducer.expire_liveness(clock.now);
        assert_eq!(reducer.state(&id), Some(BindingState::Active));
        clock.advance(1);
        reducer.expire_liveness(clock.now);
        assert_eq!(reducer.state(&id), Some(BindingState::Dead));
    }

    #[test]
    fn only_the_owner_can_apply_publisher_observations() {
        let id = binding("ses-owned", 520);
        let owner = source("owner");
        let intruder = source("intruder");
        let mut reducer = DomainReducer::default();
        reducer.activate(id.clone(), owner.clone(), 0);
        assert_eq!(
            reducer.accept_inventory(&id, owner.clone(), 1, Color::Idle, 0),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.accept_inventory(&id, intruder.clone(), 2, Color::Busy, 0),
            ObservationResult::StaleSource
        );
        assert_eq!(
            reducer.accept_event(&id, intruder.clone(), 3),
            ObservationResult::StaleSource
        );
        assert_eq!(
            reducer.update_location(&id, intruder.clone(), 4, Location::new(3, "monitor-a")),
            ObservationResult::StaleSource
        );
        assert_eq!(
            reducer.goodbye(&id, intruder, 5),
            ObservationResult::StaleSource
        );
        assert!(reducer.restore_eligible(&id));
        assert_eq!(reducer.location(&id), None);
        assert_eq!(
            reducer.projection(&id, 0),
            Some(SemanticProjection::new(Color::Idle, false))
        );
    }
}
