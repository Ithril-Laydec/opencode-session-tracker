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
}

impl Location {
    pub fn new(workspace: u32, monitor: impl Into<String>) -> Self {
        Self {
            workspace,
            monitor: monitor.into(),
        }
    }
}

#[derive(Clone, Debug)]
struct Binding {
    id: BindingId,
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

#[derive(Default)]
pub struct DomainReducer {
    bindings: Vec<Binding>,
    publisher_sequences: HashMap<PublisherSource, u64>,
}

impl DomainReducer {
    pub fn activate(&mut self, id: BindingId, now: u64) {
        if let Some(binding) = self.active_binding_mut(&id) {
            binding.last_liveness_ok = now;
            return;
        }
        for binding in &mut self.bindings {
            if binding.state == BindingState::Active && binding.id.kitty == id.kitty {
                binding.state = BindingState::Superseded;
                binding.restore_eligible = false;
            }
        }
        self.bindings.push(Binding {
            id,
            state: BindingState::Active,
            last_liveness_ok: now,
            semantic: SemanticConfirmation::at(None, now),
            restore_eligible: true,
            location: None,
        });
    }

    pub fn state(&self, id: &BindingId) -> Option<BindingState> {
        self.bindings
            .iter()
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
        if !self.is_active(id) {
            return ObservationResult::StaleSource;
        }
        self.accept_sequence(source, sequence)
    }

    pub fn accept_inventory(
        &mut self,
        id: &BindingId,
        source: PublisherSource,
        sequence: u64,
        color: Color,
        now: u64,
    ) -> ObservationResult {
        if !self.is_active(id) {
            return ObservationResult::StaleSource;
        }
        if self.accept_sequence(source, sequence) != ObservationResult::Accepted {
            return ObservationResult::Duplicate;
        }
        self.active_binding_mut(id)
            .expect("active binding was checked above")
            .semantic = SemanticConfirmation::at(Some(color), now);
        ObservationResult::Accepted
    }

    pub fn projection(&self, id: &BindingId, now: u64) -> Option<SemanticProjection> {
        self.bindings
            .iter()
            .find(|binding| binding.id == *id && binding.state == BindingState::Active)
            .map(|binding| binding.semantic.project(now))
    }

    pub fn update_location(&mut self, id: &BindingId, location: Location) -> ObservationResult {
        let Some(binding) = self.active_binding_mut(id) else {
            return ObservationResult::StaleSource;
        };
        binding.location = Some(location);
        ObservationResult::Accepted
    }

    pub fn location(&self, id: &BindingId) -> Option<Location> {
        self.bindings
            .iter()
            .find(|binding| binding.id == *id)
            .and_then(|binding| binding.location.clone())
    }

    pub fn restore_eligible(&self, id: &BindingId) -> bool {
        self.bindings
            .iter()
            .find(|binding| binding.id == *id)
            .is_some_and(|binding| binding.restore_eligible)
    }

    pub fn goodbye(&mut self, id: &BindingId) -> ObservationResult {
        let Some(binding) = self.active_binding_mut(id) else {
            return ObservationResult::StaleSource;
        };
        binding.restore_eligible = false;
        ObservationResult::Accepted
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
            .find(|binding| binding.id == *id && binding.state == BindingState::Active)
    }

    fn is_active(&self, id: &BindingId) -> bool {
        self.state(id) == Some(BindingState::Active)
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
        root_color, BindingId, BindingState, Color, DomainReducer, Location, ObservationResult,
        ProcessIdentity, PublisherSource, SemanticConfirmation, SemanticItem, SemanticProjection,
        SemanticStatus,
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
        reducer.activate(id.clone(), clock.now);

        clock.advance(29);
        reducer.expire_liveness(clock.now);
        assert_eq!(reducer.state(&id), Some(BindingState::Active));

        clock.advance(1);
        reducer.expire_liveness(clock.now);
        assert_eq!(reducer.state(&id), Some(BindingState::Dead));

        let immediate_id = binding("ses-failed", 201);
        reducer.activate(immediate_id.clone(), clock.now);
        reducer.report_liveness(&immediate_id, clock.now, false);
        assert_eq!(reducer.state(&immediate_id), Some(BindingState::Dead));
    }

    #[test]
    fn publisher_sequences_deduplicate_and_inventory_beats_events() {
        let id = binding("ses-source", 300);
        let source = PublisherSource::new("publisher", "generation");
        let mut reducer = DomainReducer::default();
        reducer.activate(id.clone(), 0);

        assert_eq!(
            reducer.accept_inventory(&id, source.clone(), 2, Color::Idle, 0),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.projection(&id, 0),
            Some(SemanticProjection::new(Color::Idle, false))
        );
        assert_eq!(
            reducer.accept_event(&id, source.clone(), 1),
            ObservationResult::Duplicate
        );
        assert_eq!(
            reducer.accept_event(&id, source.clone(), 3),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.accept_inventory(&id, source, 2, Color::Busy, 0),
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
        let y = BindingId::new(
            "ses-y",
            ProcessIdentity::new("boot", 11, 101),
            x.kitty.clone(),
        );
        let mut reducer = DomainReducer::default();
        reducer.activate(x.clone(), 0);
        assert_eq!(
            reducer.update_location(&x, Location::new(3, "monitor-a")),
            ObservationResult::Accepted
        );
        assert_eq!(
            reducer.accept_inventory(
                &x,
                PublisherSource::new("x", "first-generation"),
                1,
                Color::Busy,
                0,
            ),
            ObservationResult::Accepted
        );

        reducer.activate(y.clone(), 1);
        assert_eq!(reducer.state(&x), Some(BindingState::Superseded));
        assert!(!reducer.restore_eligible(&x));
        assert_eq!(reducer.projection(&x, 1), None);
        assert_eq!(reducer.state(&y), Some(BindingState::Active));

        assert_eq!(
            reducer.accept_inventory(
                &y,
                PublisherSource::new("y", "generation"),
                1,
                Color::Idle,
                1,
            ),
            ObservationResult::Accepted
        );
        assert_eq!(reducer.goodbye(&y), ObservationResult::Accepted);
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
            reducer.update_location(&x, Location::new(13, "monitor-b")),
            ObservationResult::StaleSource
        );
        assert_eq!(reducer.goodbye(&x), ObservationResult::StaleSource);
        assert_eq!(reducer.location(&x), Some(Location::new(3, "monitor-a")));
    }
}
