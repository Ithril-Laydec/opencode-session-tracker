use std::path::Path;

use rusqlite::{types::ValueRef, Connection, OpenFlags, TransactionBehavior};

use crate::store::{Store, StoreError};

pub const LEGACY_IMPORT_MARKER: &str = "legacy-session-tracker-v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportOutcome {
    Imported,
    AlreadyImported,
}

#[derive(Debug)]
pub enum ImportError {
    Legacy(rusqlite::Error),
    Store(StoreError),
    InvalidStatus(String),
}

impl From<rusqlite::Error> for ImportError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Legacy(error)
    }
}

impl From<StoreError> for ImportError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

struct LegacyIntent {
    session_id: String,
    priority: i64,
    status: String,
    profile: String,
    cwd: Option<String>,
    workspace: Option<i64>,
    title: String,
    project: String,
    branch: Option<String>,
    cost: f64,
}

pub fn import_legacy_intent(
    store: &mut Store,
    legacy_path: &Path,
    source_sha256: Option<&str>,
    now_unix_ms: i64,
) -> Result<ImportOutcome, ImportError> {
    if store.import_marker_exists(LEGACY_IMPORT_MARKER)? {
        return Ok(ImportOutcome::AlreadyImported);
    }
    let legacy = Connection::open_with_flags(legacy_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let intents = read_legacy_intents(&legacy)?;
    let transaction = store
        .connection_mut()
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(StoreError::from)?;
    for intent in intents {
        transaction
            .execute(
                "INSERT INTO intent_session(
                session_id, status, priority, profile, cwd, title, project, branch, cost,
                preferred_restore_workspace, preferred_restore_monitor, restore_eligible,
                created_unix_ms, updated_unix_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, 0, ?11, ?11)
             ON CONFLICT(session_id) DO NOTHING",
                rusqlite::params![
                    intent.session_id,
                    intent.status,
                    intent.priority,
                    intent.profile,
                    intent.cwd,
                    intent.title,
                    intent.project,
                    intent.branch,
                    intent.cost,
                    intent.workspace,
                    now_unix_ms,
                ],
            )
            .map_err(StoreError::from)?;
    }
    transaction.execute(
        "INSERT INTO import_marker(name, source_path, source_sha256, completed_unix_ms) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![LEGACY_IMPORT_MARKER, legacy_path.to_string_lossy(), source_sha256, now_unix_ms],
    ).map_err(StoreError::from)?;
    transaction.commit().map_err(StoreError::from)?;
    Ok(ImportOutcome::Imported)
}

fn read_legacy_intents(legacy: &Connection) -> Result<Vec<LegacyIntent>, ImportError> {
    let mut statement = legacy.prepare(
        "SELECT session_id, priority, status, profile, cwd, workspace_i3, title, project, branch, cost FROM session_status",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(LegacyIntent {
            session_id: row.get(0)?,
            priority: row.get(1)?,
            status: row
                .get::<_, Option<String>>(2)?
                .unwrap_or_else(|| "<null>".to_owned()),
            profile: row
                .get::<_, Option<String>>(3)?
                .unwrap_or_else(|| "personal".to_owned()),
            cwd: row.get(4)?,
            workspace: row.get(5)?,
            title: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
            project: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
            branch: row.get(8)?,
            cost: legacy_cost(row.get_ref(9)?),
        })
    })?;
    let intents = rows.collect::<Result<Vec<_>, _>>()?;
    for intent in &intents {
        if !matches!(
            intent.status.as_str(),
            "open" | "closed" | "reopen" | "stash"
        ) {
            return Err(ImportError::InvalidStatus(intent.status.clone()));
        }
    }
    Ok(intents)
}

fn legacy_cost(value: ValueRef<'_>) -> f64 {
    match value {
        ValueRef::Integer(cost) if cost >= 0 => cost as f64,
        ValueRef::Real(cost) if cost.is_finite() && cost >= 0.0 => cost,
        ValueRef::Text(cost) => std::str::from_utf8(cost)
            .ok()
            .and_then(|cost| cost.parse::<f64>().ok())
            .filter(|cost| cost.is_finite() && *cost >= 0.0)
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use std::{env, fs, path::PathBuf};

    use rusqlite::{params, Connection};

    use crate::{
        import::{import_legacy_intent, ImportError, ImportOutcome, LEGACY_IMPORT_MARKER},
        store::Store,
    };

    fn legacy_path(name: &str) -> PathBuf {
        env::temp_dir().join(format!(
            "session-reconciler-{name}-{}-{}.db",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ))
    }

    fn create_legacy(path: &PathBuf) -> Connection {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE session_status(session_id TEXT PRIMARY KEY, project TEXT, title TEXT, status TEXT, cost, priority INTEGER, terminal_open INTEGER, kitty_pid INTEGER, i3_mark TEXT, workspace_i3 INTEGER, cwd TEXT, branch TEXT, profile TEXT, last_idle_at TEXT);",
        )
        .unwrap();
        db
    }

    #[test]
    fn import_preserves_only_intent_and_historical_display_metadata_idempotently() {
        let path = legacy_path("import");
        let db = create_legacy(&path);
        db.execute(
            "INSERT INTO session_status VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 99, 'oc_old', ?7, ?8, ?9, NULL, 'live-fact')",
            params!["ses-import", "/legacy/project", "Legacy title", "reopen", -4.0, 7, 13, "/legacy/cwd", "legacy-branch"],
        )
        .unwrap();
        drop(db);
        let before = fs::read(&path).unwrap();
        let mut store = Store::in_memory(100).unwrap();

        assert_eq!(
            import_legacy_intent(&mut store, &path, Some("source-hash"), 100).unwrap(),
            ImportOutcome::Imported
        );
        assert_eq!(
            import_legacy_intent(&mut store, &path, Some("changed-hash"), 200).unwrap(),
            ImportOutcome::AlreadyImported
        );

        let actual = store.test_connection().query_row(
            "SELECT status, priority, profile, cwd, preferred_restore_workspace, preferred_restore_monitor, title, project, branch, cost, restore_eligible FROM intent_session WHERE session_id = 'ses-import'",
            [], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?, row.get::<_, Option<String>>(3)?, row.get::<_, Option<i64>>(4)?, row.get::<_, Option<String>>(5)?, row.get::<_, String>(6)?, row.get::<_, String>(7)?, row.get::<_, Option<String>>(8)?, row.get::<_, f64>(9)?, row.get::<_, i64>(10)?)),
        ).unwrap();
        assert_eq!(
            actual,
            (
                "reopen".into(),
                7,
                "personal".into(),
                Some("/legacy/cwd".into()),
                Some(13),
                None,
                "Legacy title".into(),
                "/legacy/project".into(),
                Some("legacy-branch".into()),
                0.0,
                0
            )
        );
        let counts = store.test_connection().query_row(
            "SELECT (SELECT COUNT(*) FROM import_marker WHERE name = ?1), (SELECT COUNT(*) FROM binding), (SELECT COUNT(*) FROM semantic_item)",
            [LEGACY_IMPORT_MARKER], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
        ).unwrap();
        assert_eq!(counts, (1, 0, 0));
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn import_rolls_back_all_rows_and_marker_when_a_new_database_write_fails() {
        let path = legacy_path("rollback");
        let db = create_legacy(&path);
        db.execute(
            "INSERT INTO session_status VALUES ('ses-good', '/project', 'good', 'open', 1, 1, 1, 1, 'mark', 3, '/cwd', 'main', 'personal', 'fact')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO session_status VALUES ('ses-bad', '/project', 'bad', 'open', 1, -1, 1, 1, 'mark', 3, '/cwd', 'main', 'personal', 'fact')",
            [],
        )
        .unwrap();
        drop(db);
        let before_failure = fs::read(&path).unwrap();
        let mut store = Store::in_memory(100).unwrap();
        store.ensure_session("already-here", 50).unwrap();

        assert!(import_legacy_intent(&mut store, &path, None, 100).is_err());
        let counts = store.test_connection().query_row(
            "SELECT (SELECT COUNT(*) FROM intent_session), (SELECT COUNT(*) FROM import_marker)", [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        ).unwrap();
        assert_eq!(counts, (1, 0));
        assert_eq!(fs::read(&path).unwrap(), before_failure);

        let db = Connection::open(&path).unwrap();
        db.execute(
            "UPDATE session_status SET priority = 2 WHERE session_id = 'ses-bad'",
            [],
        )
        .unwrap();
        drop(db);
        assert_eq!(
            import_legacy_intent(&mut store, &path, None, 200).unwrap(),
            ImportOutcome::Imported
        );
        assert_eq!(
            import_legacy_intent(&mut store, &path, None, 300).unwrap(),
            ImportOutcome::AlreadyImported
        );
        let counts = store.test_connection().query_row(
            "SELECT (SELECT COUNT(*) FROM intent_session), (SELECT COUNT(*) FROM import_marker)", [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        ).unwrap();
        assert_eq!(counts, (3, 1));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn import_rejects_invalid_or_null_status_without_changing_source_or_destination() {
        for (name, status, expected_status) in [
            ("invalid", Some("other"), "other"),
            ("null", None, "<null>"),
        ] {
            let path = legacy_path(name);
            let db = create_legacy(&path);
            db.execute(
                "INSERT INTO session_status VALUES (?1, '/project', 'bad', ?2, 1, 1, 1, 1, 'mark', 3, '/cwd', 'main', 'personal', 'fact')",
                params![format!("ses-{name}"), status],
            )
            .unwrap();
            drop(db);
            let before = fs::read(&path).unwrap();
            let mut store = Store::in_memory(100).unwrap();

            match import_legacy_intent(&mut store, &path, None, 100) {
                Err(ImportError::InvalidStatus(status)) => assert_eq!(status, expected_status),
                outcome => panic!("expected invalid status, got {outcome:?}"),
            }
            let counts = store.test_connection().query_row(
                "SELECT (SELECT COUNT(*) FROM intent_session), (SELECT COUNT(*) FROM import_marker)", [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            ).unwrap();
            assert_eq!(counts, (0, 0));
            assert_eq!(fs::read(&path).unwrap(), before);
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn import_maps_every_durable_status_and_nullable_profile_or_cwd() {
        let path = legacy_path("statuses");
        let db = create_legacy(&path);
        for (id, status, priority, profile, cwd) in [
            ("ses-open", "open", 1, Some("work"), Some("/open")),
            ("ses-closed", "closed", 2, Some("archive"), Some("/closed")),
            ("ses-stash", "stash", 3, Some("personal"), Some("/stash")),
            ("ses-reopen", "reopen", 4, None, None),
        ] {
            db.execute(
                "INSERT INTO session_status VALUES (?1, '/project', 'title', ?2, 1, ?3, 1, 1, 'mark', 3, ?4, 'main', ?5, 'fact')",
                params![id, status, priority, cwd, profile],
            )
            .unwrap();
        }
        drop(db);
        let mut store = Store::in_memory(100).unwrap();

        assert_eq!(
            import_legacy_intent(&mut store, &path, None, 100).unwrap(),
            ImportOutcome::Imported
        );
        let mut statement = store.test_connection().prepare(
            "SELECT session_id, status, priority, profile, cwd FROM intent_session ORDER BY session_id",
        ).unwrap();
        let actual = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            actual,
            vec![
                (
                    "ses-closed".into(),
                    "closed".into(),
                    2,
                    "archive".into(),
                    Some("/closed".into())
                ),
                (
                    "ses-open".into(),
                    "open".into(),
                    1,
                    "work".into(),
                    Some("/open".into())
                ),
                (
                    "ses-reopen".into(),
                    "reopen".into(),
                    4,
                    "personal".into(),
                    None
                ),
                (
                    "ses-stash".into(),
                    "stash".into(),
                    3,
                    "personal".into(),
                    Some("/stash".into())
                ),
            ]
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn import_coerces_legacy_costs_to_finite_non_negative_display_values() {
        let path = legacy_path("costs");
        let db = create_legacy(&path);
        db.execute_batch(
            "INSERT INTO session_status(session_id, project, status, cost, priority) VALUES
                ('ses-null', '/project', 'open', NULL, 1),
                ('ses-text', '/project', 'open', '3.25', 1),
                ('ses-text-invalid', '/project', 'open', 'not-a-number', 1),
                ('ses-blob', '/project', 'open', X'00FF', 1),
                ('ses-negative', '/project', 'open', -2.0, 1),
                ('ses-infinite', '/project', 'open', 1e999, 1);",
        )
        .unwrap();
        assert!(db
            .query_row(
                "SELECT cost FROM session_status WHERE session_id = 'ses-infinite'",
                [],
                |row| row.get::<_, f64>(0),
            )
            .unwrap()
            .is_infinite());
        drop(db);
        let mut store = Store::in_memory(100).unwrap();

        import_legacy_intent(&mut store, &path, None, 100).unwrap();
        let mut statement = store
            .test_connection()
            .prepare("SELECT session_id, cost FROM intent_session ORDER BY session_id")
            .unwrap();
        let actual = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            actual,
            vec![
                ("ses-blob".into(), 0.0),
                ("ses-infinite".into(), 0.0),
                ("ses-negative".into(), 0.0),
                ("ses-null".into(), 0.0),
                ("ses-text".into(), 3.25),
                ("ses-text-invalid".into(), 0.0),
            ]
        );
        fs::remove_file(path).unwrap();
    }
}
