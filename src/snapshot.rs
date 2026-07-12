use std::collections::BTreeMap;

use crate::domain::Color;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Slot {
    pub color: Color,
    pub degraded: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub daemon_generation: String,
    pub revision: u64,
    pub generated_at_unix_ms: i64,
    pub slots: BTreeMap<String, Slot>,
}
