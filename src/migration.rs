use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

const VERSION: i64 = 2;

const V1_DDL: &str = "
CREATE TABLE schema_migration(version INTEGER PRIMARY KEY, applied_unix_ms INTEGER NOT NULL);
CREATE TABLE intent_session(session_id TEXT PRIMARY KEY, status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','closed','reopen','stash')), priority INTEGER NOT NULL DEFAULT 0 CHECK(priority >= 0), profile TEXT NOT NULL DEFAULT 'personal', cwd TEXT, title TEXT NOT NULL DEFAULT '', project TEXT NOT NULL DEFAULT '', branch TEXT, cost REAL NOT NULL DEFAULT 0 CHECK(cost >= 0), preferred_restore_workspace INTEGER, preferred_restore_monitor TEXT, restore_eligible INTEGER NOT NULL DEFAULT 0 CHECK(restore_eligible IN (0,1)), created_unix_ms INTEGER NOT NULL, updated_unix_ms INTEGER NOT NULL);
CREATE TABLE opencode_incarnation(boot_id TEXT NOT NULL, pid INTEGER NOT NULL CHECK(pid > 0), starttime_ticks INTEGER NOT NULL CHECK(starttime_ticks > 0), executable TEXT NOT NULL, PRIMARY KEY(boot_id,pid,starttime_ticks));
CREATE TABLE kitty_incarnation(boot_id TEXT NOT NULL, pid INTEGER NOT NULL CHECK(pid > 0), starttime_ticks INTEGER NOT NULL CHECK(starttime_ticks > 0), comm TEXT NOT NULL, PRIMARY KEY(boot_id,pid,starttime_ticks));
CREATE TABLE publisher_source(publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL, max_accepted_seq INTEGER NOT NULL DEFAULT 0 CHECK(max_accepted_seq >= 0), PRIMARY KEY(publisher_id,publisher_generation));
CREATE TABLE binding(binding_id INTEGER PRIMARY KEY, session_id TEXT NOT NULL REFERENCES intent_session(session_id), op_boot_id TEXT NOT NULL, op_pid INTEGER NOT NULL, op_starttime_ticks INTEGER NOT NULL, kitty_boot_id TEXT NOT NULL, kitty_pid INTEGER NOT NULL, kitty_starttime_ticks INTEGER NOT NULL, publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL, association_generation INTEGER NOT NULL CHECK(association_generation > 0), state TEXT NOT NULL CHECK(state IN ('active','superseded','dead')), restore_eligible INTEGER NOT NULL CHECK(restore_eligible IN (0,1)), inventory_seq INTEGER NOT NULL DEFAULT 0 CHECK(inventory_seq >= 0), x11_window INTEGER, i3_mark TEXT, workspace INTEGER, monitor TEXT, FOREIGN KEY(op_boot_id,op_pid,op_starttime_ticks) REFERENCES opencode_incarnation(boot_id,pid,starttime_ticks), FOREIGN KEY(kitty_boot_id,kitty_pid,kitty_starttime_ticks) REFERENCES kitty_incarnation(boot_id,pid,starttime_ticks), FOREIGN KEY(publisher_id,publisher_generation) REFERENCES publisher_source(publisher_id,publisher_generation));
CREATE TABLE semantic_item(publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL, session_id TEXT NOT NULL, parent_session_id TEXT, status TEXT NOT NULL, pending_permission INTEGER NOT NULL CHECK(pending_permission IN (0,1)), pending_question INTEGER NOT NULL CHECK(pending_question IN (0,1)), title TEXT, project TEXT, branch TEXT, cost REAL CHECK(cost >= 0), inventory_seq INTEGER NOT NULL, PRIMARY KEY(publisher_id,publisher_generation,session_id), FOREIGN KEY(publisher_id,publisher_generation) REFERENCES publisher_source(publisher_id,publisher_generation));
CREATE TABLE projection_meta(id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL CHECK(revision >= 0), material_hash TEXT NOT NULL);
CREATE TABLE import_marker(name TEXT PRIMARY KEY, source_path TEXT NOT NULL, source_sha256 TEXT, completed_unix_ms INTEGER NOT NULL);
CREATE UNIQUE INDEX ux_active_session ON binding(session_id) WHERE state='active';
CREATE UNIQUE INDEX ux_active_opencode ON binding(op_boot_id,op_pid,op_starttime_ticks) WHERE state='active';
CREATE UNIQUE INDEX ux_active_kitty ON binding(kitty_boot_id,kitty_pid,kitty_starttime_ticks) WHERE state='active';
CREATE UNIQUE INDEX ux_active_x11 ON binding(x11_window) WHERE state='active' AND x11_window IS NOT NULL;
CREATE INDEX ix_intent_list ON intent_session(project,status,updated_unix_ms DESC);
CREATE INDEX ix_intent_priority ON intent_session(status,priority DESC);
CREATE INDEX ix_binding_state ON binding(state);
CREATE INDEX ix_binding_workspace ON binding(workspace) WHERE state='active';
CREATE INDEX ix_semantic_parent ON semantic_item(publisher_id,publisher_generation,parent_session_id);
";

const V2_DDL: &str = "
ALTER TABLE intent_session ADD COLUMN parent_session_id TEXT;
ALTER TABLE intent_session ADD COLUMN source_created_unix_ms INTEGER;
ALTER TABLE intent_session ADD COLUMN source_updated_unix_ms INTEGER;
CREATE TABLE import_source(marker_name TEXT NOT NULL, role TEXT NOT NULL CHECK(role IN ('legacy','opencode')), path TEXT NOT NULL, fingerprint TEXT, PRIMARY KEY(marker_name, role));
CREATE TABLE semantic_request(
  publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL,
  session_id TEXT NOT NULL, request_kind TEXT NOT NULL CHECK(request_kind IN ('permission','question')),
  request_id TEXT NOT NULL, accepted_seq INTEGER NOT NULL CHECK(accepted_seq >= 0),
  PRIMARY KEY(publisher_id,publisher_generation,session_id,request_kind,request_id),
  FOREIGN KEY(publisher_id,publisher_generation) REFERENCES publisher_source(publisher_id,publisher_generation)
);
CREATE INDEX ix_semantic_request_session ON semantic_request(publisher_id,publisher_generation,session_id);
CREATE TABLE event_source(publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL,
  PRIMARY KEY(publisher_id,publisher_generation),
  FOREIGN KEY(publisher_id,publisher_generation) REFERENCES publisher_source(publisher_id,publisher_generation));
";

const IMPORT_SOURCE_DDL: &str = "
CREATE TABLE IF NOT EXISTS import_source(marker_name TEXT NOT NULL, role TEXT NOT NULL CHECK(role IN ('legacy','opencode')), path TEXT NOT NULL, fingerprint TEXT, PRIMARY KEY(marker_name, role));
CREATE TABLE IF NOT EXISTS semantic_request(
  publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL,
  session_id TEXT NOT NULL, request_kind TEXT NOT NULL CHECK(request_kind IN ('permission','question')),
  request_id TEXT NOT NULL, accepted_seq INTEGER NOT NULL CHECK(accepted_seq >= 0),
  PRIMARY KEY(publisher_id,publisher_generation,session_id,request_kind,request_id),
  FOREIGN KEY(publisher_id,publisher_generation) REFERENCES publisher_source(publisher_id,publisher_generation)
);
CREATE INDEX IF NOT EXISTS ix_semantic_request_session ON semantic_request(publisher_id,publisher_generation,session_id);
CREATE TABLE IF NOT EXISTS event_source(publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL,
  PRIMARY KEY(publisher_id,publisher_generation),
  FOREIGN KEY(publisher_id,publisher_generation) REFERENCES publisher_source(publisher_id,publisher_generation));
";

pub fn migrate(connection: &mut Connection, applied_unix_ms: i64) -> rusqlite::Result<()> {
    connection.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000; PRAGMA journal_mode=WAL;",
    )?;
    let migration_table = connection
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'schema_migration'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if migration_table.is_none() {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute_batch(V1_DDL)?;
        transaction.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (1, ?1)",
            [applied_unix_ms],
        )?;
        transaction.execute_batch(V2_DDL)?;
        transaction.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (2, ?1)",
            [applied_unix_ms],
        )?;
        return transaction.commit();
    }

    let version = connection
        .query_row("SELECT MAX(version) FROM schema_migration", [], |row| {
            row.get::<_, i64>(0)
        })
        .optional()?;
    match version {
        Some(1) => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute_batch(V2_DDL)?;
            transaction.execute(
                "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (2, ?1)",
                [applied_unix_ms],
            )?;
            transaction.commit()
        }
        Some(VERSION) => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute_batch(IMPORT_SOURCE_DDL)?;
            transaction.commit()
        }
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

#[cfg(test)]
mod tests {
    use super::{migrate, V1_DDL};
    use rusqlite::{params, Connection};

    #[test]
    fn migration_creates_the_v2_contract_once_with_required_constraints_and_indexes() {
        let mut db = Connection::open_in_memory().unwrap();

        migrate(&mut db, 100).unwrap();
        migrate(&mut db, 200).unwrap();

        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM schema_migration", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        for column in [
            "parent_session_id",
            "source_created_unix_ms",
            "source_updated_unix_ms",
        ] {
            assert!(db
                .prepare("SELECT 1 FROM pragma_table_info('intent_session') WHERE name = ?1")
                .unwrap()
                .exists([column])
                .unwrap());
        }
        assert!(db
            .execute(
                "INSERT INTO intent_session(session_id, status, priority, created_unix_ms, updated_unix_ms) VALUES ('bad', 'invalid', 0, 1, 1)",
                [],
            )
            .is_err());
        assert!(db
            .execute(
                "INSERT INTO intent_session(session_id, priority, created_unix_ms, updated_unix_ms) VALUES ('negative', -1, 1, 1)",
                [],
            )
            .is_err());
        assert!(db
            .execute(
                "INSERT INTO binding(binding_id, session_id, op_boot_id, op_pid, op_starttime_ticks, kitty_boot_id, kitty_pid, kitty_starttime_ticks, publisher_id, publisher_generation, association_generation, state, restore_eligible) VALUES (1, 'missing', 'boot', 1, 1, 'boot', 2, 2, 'publisher', 'generation', 1, 'active', 1)",
                params![],
            )
            .is_err());

        let indexes = db
            .prepare("SELECT name FROM sqlite_master WHERE type = 'index' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        for expected in "ix_binding_state ix_binding_workspace ix_intent_list ix_intent_priority ix_semantic_parent ux_active_kitty ux_active_opencode ux_active_session ux_active_x11".split_whitespace() {
            assert!(
                indexes.contains(&expected.to_string()),
                "missing {expected}"
            );
        }
    }

    #[test]
    fn migration_upgrades_existing_v1_databases_with_historical_metadata_columns() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(V1_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (1, 10)",
            [],
        )
        .unwrap();

        migrate(&mut db, 20).unwrap();

        assert_eq!(
            db.prepare("SELECT version FROM schema_migration ORDER BY version")
                .unwrap()
                .query_map([], |row| row.get::<_, i64>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            vec![1, 2]
        );
        assert_eq!(
            db.prepare(
                "SELECT name FROM pragma_table_info('intent_session')
                 WHERE name IN ('parent_session_id', 'source_created_unix_ms',
                                'source_updated_unix_ms')
                 ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
            vec![
                "parent_session_id",
                "source_created_unix_ms",
                "source_updated_unix_ms",
            ]
        );
    }

    #[test]
    fn migration_upgrades_an_existing_v2_database_with_event_tables_idempotently() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db, 10).unwrap();
        db.execute(
            "INSERT INTO intent_session(session_id, title, project, created_unix_ms, updated_unix_ms)
             VALUES ('historical', 'Historical', '/old', 1, 2)",
            [],
        )
        .unwrap();
        db.execute_batch(
            "DROP TABLE semantic_request;
             DROP TABLE event_source;",
        )
        .unwrap();
        migrate(&mut db, 20).unwrap();
        migrate(&mut db, 30).unwrap();

        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            2
        );
        assert_eq!(
            db.query_row(
                "SELECT title, project, restore_eligible FROM intent_session WHERE session_id='historical'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
            )
            .unwrap(),
            ("Historical".into(), "/old".into(), 0)
        );
        assert!(
            db.query_row("SELECT COUNT(*) FROM semantic_request", [], |row| row
                .get::<_, i64>(0))
                .unwrap()
                == 0
        );
        assert!(
            db.query_row("SELECT COUNT(*) FROM event_source", [], |row| row
                .get::<_, i64>(0))
                .unwrap()
                == 0
        );
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM binding", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
