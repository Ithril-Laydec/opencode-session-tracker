use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::{
    domain::Location,
    migration::migrate,
    rpc::{EffectiveState, IntentStatus, SessionRow},
};

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Debug)]
pub enum StoreError {
    Sql(rusqlite::Error),
    InvalidDisplayCost,
    SessionNotFound,
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(error)
    }
}

pub struct Store {
    connection: Connection,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DisplayMetadata<'a> {
    pub title: Option<&'a str>,
    pub project: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub cost: Option<f64>,
}

impl Store {
    pub fn open(path: impl AsRef<Path>, now_unix_ms: i64) -> StoreResult<Self> {
        let mut connection = Connection::open(path)?;
        migrate(&mut connection, now_unix_ms)?;
        Ok(Self { connection })
    }

    pub fn in_memory(now_unix_ms: i64) -> StoreResult<Self> {
        let mut connection = Connection::open_in_memory()?;
        migrate(&mut connection, now_unix_ms)?;
        Ok(Self { connection })
    }

    pub fn ensure_session(&mut self, session_id: &str, now_unix_ms: i64) -> StoreResult<()> {
        self.connection.execute(
            "INSERT INTO intent_session(session_id, created_unix_ms, updated_unix_ms) VALUES (?1, ?2, ?2) ON CONFLICT(session_id) DO NOTHING",
            params![session_id, now_unix_ms],
        )?;
        Ok(())
    }

    pub fn refresh_display_metadata(
        &mut self,
        session_id: &str,
        metadata: DisplayMetadata<'_>,
        now_unix_ms: i64,
    ) -> StoreResult<()> {
        if metadata
            .cost
            .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
        {
            return Err(StoreError::InvalidDisplayCost);
        }
        self.connection.execute(
            "UPDATE intent_session SET
                title = CASE WHEN ?1 THEN ?2 ELSE title END,
                project = CASE WHEN ?3 THEN ?4 ELSE project END,
                branch = CASE WHEN ?5 THEN ?6 ELSE branch END,
                cost = CASE WHEN ?7 THEN ?8 ELSE cost END,
                updated_unix_ms = ?9
             WHERE session_id = ?10",
            params![
                metadata.title.is_some(),
                metadata.title,
                metadata.project.is_some(),
                metadata.project,
                metadata.branch.is_some(),
                metadata.branch,
                metadata.cost.is_some(),
                metadata.cost,
                now_unix_ms,
                session_id,
            ],
        )?;
        Ok(())
    }

    pub fn set_preferred_restore_location(
        &mut self,
        session_id: &str,
        location: &Location,
        now_unix_ms: i64,
    ) -> StoreResult<()> {
        let updated = self.connection.execute(
            "UPDATE intent_session
             SET preferred_restore_workspace = ?1,
                 preferred_restore_monitor = ?2,
                 updated_unix_ms = ?3
             WHERE session_id = ?4",
            params![
                location.workspace,
                location.monitor,
                now_unix_ms,
                session_id
            ],
        )?;
        if updated == 0 {
            return Err(StoreError::SessionNotFound);
        }
        Ok(())
    }

    pub fn preferred_restore_location(&self, session_id: &str) -> StoreResult<Option<Location>> {
        self.connection
            .query_row(
                "SELECT preferred_restore_workspace, preferred_restore_monitor
                 FROM intent_session WHERE session_id = ?1",
                [session_id],
                |row| {
                    Ok((
                        row.get::<_, Option<u32>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()
            .map(|location| {
                location.and_then(|(workspace, monitor)| {
                    workspace
                        .zip(monitor)
                        .map(|(workspace, monitor)| Location { workspace, monitor })
                })
            })
            .map_err(Into::into)
    }

    pub fn list_priority(
        &self,
        project: Option<&str>,
        cwd: Option<&str>,
    ) -> StoreResult<Vec<SessionRow>> {
        let mut statement = self.connection.prepare(
            "SELECT intent.session_id, intent.project, intent.cwd, intent.title, intent.branch,
                    intent.cost, intent.status, intent.priority, intent.profile,
                    intent.created_unix_ms, intent.updated_unix_ms, binding.workspace,
                    semantic.status, semantic.pending_permission, semantic.pending_question
             FROM intent_session AS intent
             JOIN binding ON binding.session_id = intent.session_id AND binding.state = 'active'
             JOIN semantic_item AS semantic ON semantic.publisher_id = binding.publisher_id
                 AND semantic.publisher_generation = binding.publisher_generation
                 AND semantic.session_id = intent.session_id
                 AND semantic.inventory_seq = binding.inventory_seq
             WHERE intent.status IN ('open', 'reopen')
               AND semantic.parent_session_id IS NULL
               AND (?1 IS NULL OR intent.project = ?1)
               AND (?2 IS NULL OR intent.cwd = ?2)
             ORDER BY intent.priority DESC, intent.session_id ASC",
        )?;
        let rows = statement
            .query_map(params![project, cwd], |row| {
                let status = match row.get::<_, String>(6)?.as_str() {
                    "open" => IntentStatus::Open,
                    "reopen" => IntentStatus::Reopen,
                    _ => return Err(rusqlite::Error::InvalidQuery),
                };
                let effective_state = match (
                    row.get::<_, String>(12)?.as_str(),
                    row.get::<_, bool>(13)?,
                    row.get::<_, bool>(14)?,
                ) {
                    (_, true, _) => EffectiveState::Permission,
                    (_, false, true) => EffectiveState::Question,
                    ("idle", false, false) => EffectiveState::Idle,
                    ("busy" | "retry", false, false) => EffectiveState::Busy,
                    _ => EffectiveState::Unknown,
                };
                Ok(SessionRow {
                    session_id: row.get(0)?,
                    project: row.get(1)?,
                    cwd: row.get(2)?,
                    title: row.get(3)?,
                    branch: row.get(4)?,
                    cost: row.get(5)?,
                    status,
                    priority: row.get(7)?,
                    profile: row.get(8)?,
                    created_at_unix_ms: row.get(9)?,
                    updated_at_unix_ms: row.get(10)?,
                    effective_state: Some(effective_state),
                    workspace: row.get(11)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into);
        rows
    }

    pub(crate) fn import_marker_exists(&self, name: &str) -> StoreResult<bool> {
        self.connection
            .query_row(
                "SELECT 1 FROM import_marker WHERE name = ?1",
                [name],
                |_| Ok(()),
            )
            .optional()
            .map(|marker| marker.is_some())
            .map_err(Into::into)
    }

    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }

    #[cfg(test)]
    pub(crate) fn test_connection(&self) -> &Connection {
        &self.connection
    }
}

#[cfg(test)]
mod tests {
    use super::{DisplayMetadata, Store, StoreError};
    use crate::rpc::{IntentStatus, SessionRow};
    use rusqlite::params;

    fn add_binding(
        store: &Store,
        binding_id: i64,
        session_id: &str,
        binding_state: &str,
        parent_id: Option<&str>,
        semantic_status: &str,
        pending_permission: bool,
        pending_question: bool,
        workspace: i64,
    ) {
        let db = store.test_connection();
        let kitty_pid = binding_id + 100;
        db.execute(
            "INSERT OR IGNORE INTO publisher_source VALUES ('publisher', 'generation', 1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO opencode_incarnation VALUES ('boot', ?1, ?1, 'opencode')",
            [binding_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO kitty_incarnation VALUES ('boot', ?1, ?2, 'kitty')",
            params![kitty_pid, binding_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO binding(binding_id, session_id, op_boot_id, op_pid, op_starttime_ticks, kitty_boot_id, kitty_pid, kitty_starttime_ticks, publisher_id, publisher_generation, association_generation, state, restore_eligible, inventory_seq, workspace) VALUES (?1, ?2, 'boot', ?1, ?1, 'boot', ?3, ?1, 'publisher', 'generation', ?1, ?4, 1, 1, ?5)",
            params![binding_id, session_id, kitty_pid, binding_state, workspace],
        )
        .unwrap();
        db.execute(
            "INSERT INTO semantic_item VALUES ('publisher', 'generation', ?1, ?2, ?3, ?4, ?5, NULL, NULL, NULL, NULL, 1)",
            params![session_id, parent_id, semantic_status, pending_permission, pending_question],
        )
        .unwrap();
    }

    #[test]
    fn display_metadata_refreshes_only_supplied_listing_fields() {
        let mut store = Store::in_memory(10).unwrap();
        store.ensure_session("ses-1", 10).unwrap();

        store
            .refresh_display_metadata(
                "ses-1",
                DisplayMetadata {
                    title: Some("New title"),
                    project: Some("/new/project"),
                    branch: Some("main"),
                    cost: Some(3.5),
                },
                20,
            )
            .unwrap();
        store
            .refresh_display_metadata(
                "ses-1",
                DisplayMetadata {
                    title: None,
                    project: Some("/newer/project"),
                    branch: None,
                    cost: None,
                },
                30,
            )
            .unwrap();

        let actual = store.test_connection().query_row(
            "SELECT title, project, branch, cost, restore_eligible, updated_unix_ms FROM intent_session WHERE session_id = 'ses-1'",
            [], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?, row.get::<_, f64>(3)?, row.get::<_, i64>(4)?, row.get::<_, i64>(5)?)),
        ).unwrap();
        assert_eq!(
            actual,
            (
                "New title".into(),
                "/newer/project".into(),
                Some("main".into()),
                3.5,
                0,
                30
            )
        );
    }

    #[test]
    fn display_metadata_rejects_non_finite_or_negative_cost_without_writing() {
        let mut store = Store::in_memory(10).unwrap();
        store.ensure_session("ses-1", 10).unwrap();

        for cost in [-1.0, f64::INFINITY, f64::NAN] {
            let result = store.refresh_display_metadata(
                "ses-1",
                DisplayMetadata {
                    title: None,
                    project: None,
                    branch: None,
                    cost: Some(cost),
                },
                20,
            );
            assert!(matches!(result, Err(StoreError::InvalidDisplayCost)));
        }

        let actual = store
            .test_connection()
            .query_row(
                "SELECT cost, updated_unix_ms FROM intent_session WHERE session_id = 'ses-1'",
                [],
                |row| Ok((row.get::<_, f64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(actual, (0.0, 10));
    }

    #[test]
    fn list_priority_rejects_unbound_open_or_reopen_intents() {
        let mut store = Store::in_memory(10).unwrap();
        for (session_id, status, priority, project, cwd, title, cost) in [
            (
                "ses-open-high",
                "open",
                10,
                "/alpha",
                "/alpha",
                "Open high",
                1.25,
            ),
            (
                "ses-reopen",
                "reopen",
                10,
                "/alpha",
                "/alpha",
                "Reopen",
                2.5,
            ),
            (
                "ses-open-low",
                "open",
                1,
                "/beta",
                "/other",
                "Open low",
                0.0,
            ),
            (
                "ses-closed",
                "closed",
                99,
                "/alpha",
                "/alpha",
                "Closed",
                9.0,
            ),
            ("ses-stash", "stash", 98, "/alpha", "/alpha", "Stash", 8.0),
        ] {
            store.ensure_session(session_id, 10).unwrap();
            store.test_connection().execute(
                "UPDATE intent_session SET status = ?1, priority = ?2, project = ?3, cwd = ?4, title = ?5, cost = ?6, branch = 'main', profile = 'personal', created_unix_ms = 11, updated_unix_ms = 12 WHERE session_id = ?7",
                params![status, priority, project, cwd, title, cost, session_id],
            ).unwrap();
        }

        let all = store.list_priority(None, None).unwrap();
        let alpha = store.list_priority(Some("/alpha"), Some("/alpha")).unwrap();

        assert!(all.is_empty());
        assert_eq!(
            alpha
                .iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn list_priority_returns_validated_live_root_projection_in_priority_order() {
        let mut store = Store::in_memory(10).unwrap();
        for (session_id, status, priority, project, cwd, title, cost) in [
            ("ses-root-high", "open", 10, "/alpha", "/alpha", "High", 1.0),
            (
                "ses-root-reopen",
                "reopen",
                10,
                "/alpha",
                "/alpha",
                "Reopen",
                2.0,
            ),
            ("ses-root-busy", "open", 2, "/beta", "/other", "Busy", 2.5),
            ("ses-root-low", "open", 1, "/beta", "/other", "Low", 3.0),
            ("ses-root-idle", "open", 0, "/beta", "/other", "Idle", 3.5),
            ("ses-child", "open", 99, "/alpha", "/alpha", "Child", 4.0),
            ("ses-dead", "open", 98, "/alpha", "/alpha", "Dead", 5.0),
            (
                "ses-closed",
                "closed",
                97,
                "/alpha",
                "/alpha",
                "Closed",
                6.0,
            ),
            ("ses-stash", "stash", 96, "/alpha", "/alpha", "Stash", 7.0),
        ] {
            store.ensure_session(session_id, 10).unwrap();
            store.test_connection().execute(
                "UPDATE intent_session SET status = ?1, priority = ?2, project = ?3, cwd = ?4, title = ?5, cost = ?6, branch = 'main', profile = 'personal', created_unix_ms = 11, updated_unix_ms = 12 WHERE session_id = ?7",
                params![status, priority, project, cwd, title, cost, session_id],
            ).unwrap();
        }
        add_binding(
            &store,
            1,
            "ses-root-high",
            "active",
            None,
            "idle",
            true,
            false,
            13,
        );
        add_binding(
            &store,
            2,
            "ses-root-reopen",
            "active",
            None,
            "busy",
            false,
            true,
            3,
        );
        add_binding(
            &store,
            8,
            "ses-root-busy",
            "active",
            None,
            "retry",
            false,
            false,
            10,
        );
        add_binding(
            &store,
            3,
            "ses-root-low",
            "active",
            None,
            "other",
            false,
            false,
            5,
        );
        add_binding(
            &store,
            9,
            "ses-root-idle",
            "active",
            None,
            "idle",
            false,
            false,
            9,
        );
        add_binding(
            &store,
            4,
            "ses-child",
            "active",
            Some("ses-root-high"),
            "busy",
            false,
            false,
            4,
        );
        add_binding(&store, 5, "ses-dead", "dead", None, "idle", false, false, 6);
        add_binding(
            &store,
            6,
            "ses-closed",
            "active",
            None,
            "idle",
            false,
            false,
            7,
        );
        add_binding(
            &store,
            7,
            "ses-stash",
            "active",
            None,
            "idle",
            false,
            false,
            8,
        );

        assert_eq!(
            store.list_priority(None, None).unwrap(),
            vec![
                SessionRow {
                    session_id: "ses-root-high".into(),
                    project: "/alpha".into(),
                    cwd: "/alpha".into(),
                    title: "High".into(),
                    branch: Some("main".into()),
                    cost: 1.0,
                    status: IntentStatus::Open,
                    priority: 10,
                    profile: "personal".into(),
                    created_at_unix_ms: 11,
                    updated_at_unix_ms: 12,
                    effective_state: Some(crate::rpc::EffectiveState::Permission),
                    workspace: Some(13)
                },
                SessionRow {
                    session_id: "ses-root-reopen".into(),
                    project: "/alpha".into(),
                    cwd: "/alpha".into(),
                    title: "Reopen".into(),
                    branch: Some("main".into()),
                    cost: 2.0,
                    status: IntentStatus::Reopen,
                    priority: 10,
                    profile: "personal".into(),
                    created_at_unix_ms: 11,
                    updated_at_unix_ms: 12,
                    effective_state: Some(crate::rpc::EffectiveState::Question),
                    workspace: Some(3)
                },
                SessionRow {
                    session_id: "ses-root-busy".into(),
                    project: "/beta".into(),
                    cwd: "/other".into(),
                    title: "Busy".into(),
                    branch: Some("main".into()),
                    cost: 2.5,
                    status: IntentStatus::Open,
                    priority: 2,
                    profile: "personal".into(),
                    created_at_unix_ms: 11,
                    updated_at_unix_ms: 12,
                    effective_state: Some(crate::rpc::EffectiveState::Busy),
                    workspace: Some(10)
                },
                SessionRow {
                    session_id: "ses-root-low".into(),
                    project: "/beta".into(),
                    cwd: "/other".into(),
                    title: "Low".into(),
                    branch: Some("main".into()),
                    cost: 3.0,
                    status: IntentStatus::Open,
                    priority: 1,
                    profile: "personal".into(),
                    created_at_unix_ms: 11,
                    updated_at_unix_ms: 12,
                    effective_state: Some(crate::rpc::EffectiveState::Unknown),
                    workspace: Some(5)
                },
                SessionRow {
                    session_id: "ses-root-idle".into(),
                    project: "/beta".into(),
                    cwd: "/other".into(),
                    title: "Idle".into(),
                    branch: Some("main".into()),
                    cost: 3.5,
                    status: IntentStatus::Open,
                    priority: 0,
                    profile: "personal".into(),
                    created_at_unix_ms: 11,
                    updated_at_unix_ms: 12,
                    effective_state: Some(crate::rpc::EffectiveState::Idle),
                    workspace: Some(9)
                },
            ]
        );
        assert_eq!(
            store
                .list_priority(Some("/alpha"), Some("/alpha"))
                .unwrap()
                .iter()
                .map(|row| row.session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["ses-root-high", "ses-root-reopen"]
        );
    }
}
