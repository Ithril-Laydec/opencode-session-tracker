use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

const VERSION: i64 = 6;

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

const V4_DDL: &str =
    "CREATE INDEX IF NOT EXISTS ix_intent_parent ON intent_session(parent_session_id);";

const V5_DDL: &str = "
DROP INDEX IF EXISTS ux_active_session;
DROP INDEX IF EXISTS ux_active_opencode;
DROP INDEX IF EXISTS ux_active_kitty;
DROP INDEX IF EXISTS ux_active_x11;
DROP INDEX IF EXISTS ix_binding_state;
DROP INDEX IF EXISTS ix_binding_workspace;
ALTER TABLE binding RENAME TO binding_v4;
CREATE TABLE binding(
  binding_id INTEGER PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES intent_session(session_id),
  op_boot_id TEXT NOT NULL, op_pid INTEGER NOT NULL, op_starttime_ticks INTEGER NOT NULL,
  kitty_boot_id TEXT NOT NULL, kitty_pid INTEGER NOT NULL, kitty_starttime_ticks INTEGER NOT NULL,
  publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL,
  association_generation INTEGER NOT NULL CHECK(association_generation > 0),
  state TEXT NOT NULL CHECK(state IN ('active','detached','superseded','dead')),
  restore_eligible INTEGER NOT NULL CHECK(restore_eligible IN (0,1)),
  event_seq INTEGER NOT NULL DEFAULT 0 CHECK(event_seq >= 0),
  x11_window INTEGER, i3_mark TEXT, workspace INTEGER, monitor TEXT,
  detached_at_unix_ms INTEGER, detach_deadline_unix_ms INTEGER,
  detach_reason TEXT CHECK(detach_reason IS NULL OR detach_reason IN ('generic_dispose','legacy_goodbye')),
  replaced_at_unix_ms INTEGER,
  replacement_reason TEXT CHECK(replacement_reason IS NULL OR replacement_reason IN ('publisher_handoff')),
  dead_at_unix_ms INTEGER,
  dead_reason TEXT CHECK(dead_reason IS NULL OR dead_reason IN ('collector_absent','liveness_timeout','legacy_migration')),
  CHECK((detached_at_unix_ms IS NULL) = (detach_deadline_unix_ms IS NULL)),
  CHECK((detached_at_unix_ms IS NULL) = (detach_reason IS NULL)),
  CHECK(detach_deadline_unix_ms IS NULL OR detach_deadline_unix_ms >= detached_at_unix_ms),
  CHECK((replaced_at_unix_ms IS NULL) = (replacement_reason IS NULL)),
  CHECK((dead_at_unix_ms IS NULL) = (dead_reason IS NULL)),
  CHECK(state != 'detached' OR detached_at_unix_ms IS NOT NULL),
  CHECK(state != 'dead' OR dead_at_unix_ms IS NOT NULL),
  FOREIGN KEY(op_boot_id,op_pid,op_starttime_ticks)
    REFERENCES opencode_incarnation(boot_id,pid,starttime_ticks),
  FOREIGN KEY(kitty_boot_id,kitty_pid,kitty_starttime_ticks)
    REFERENCES kitty_incarnation(boot_id,pid,starttime_ticks),
  FOREIGN KEY(publisher_id,publisher_generation)
    REFERENCES publisher_source(publisher_id,publisher_generation)
);
INSERT INTO binding(
  binding_id,session_id,op_boot_id,op_pid,op_starttime_ticks,
  kitty_boot_id,kitty_pid,kitty_starttime_ticks,publisher_id,publisher_generation,
  association_generation,state,restore_eligible,event_seq,x11_window,i3_mark,workspace,monitor,
  dead_at_unix_ms,dead_reason
)
SELECT binding_id,session_id,op_boot_id,op_pid,op_starttime_ticks,
       kitty_boot_id,kitty_pid,kitty_starttime_ticks,publisher_id,publisher_generation,
       association_generation,state,restore_eligible,event_seq,x11_window,i3_mark,workspace,monitor,
       CASE WHEN state='dead' THEN (SELECT applied_unix_ms FROM v5_migration_context) END,
       CASE WHEN state='dead' THEN 'legacy_migration' END
FROM binding_v4;
DROP TABLE binding_v4;
CREATE UNIQUE INDEX ux_active_session ON binding(session_id) WHERE state IN ('active','detached');
CREATE UNIQUE INDEX ux_active_opencode ON binding(op_boot_id,op_pid,op_starttime_ticks) WHERE state IN ('active','detached');
CREATE UNIQUE INDEX ux_active_kitty ON binding(kitty_boot_id,kitty_pid,kitty_starttime_ticks) WHERE state IN ('active','detached');
CREATE UNIQUE INDEX ux_active_x11 ON binding(x11_window) WHERE state IN ('active','detached') AND x11_window IS NOT NULL;
CREATE INDEX ix_binding_state ON binding(state);
CREATE INDEX ix_binding_workspace ON binding(workspace) WHERE state IN ('active','detached');
";

pub fn migrate(connection: &mut Connection, applied_unix_ms: i64) -> rusqlite::Result<()> {
    migrate_internal(connection, applied_unix_ms, false)
}

fn apply_v5(transaction: &Transaction<'_>, applied_unix_ms: i64) -> rusqlite::Result<()> {
    transaction.execute_batch(
        "CREATE TEMP TABLE v5_migration_context(applied_unix_ms INTEGER NOT NULL);",
    )?;
    transaction.execute(
        "INSERT INTO v5_migration_context(applied_unix_ms) VALUES (?1)",
        [applied_unix_ms],
    )?;
    transaction.execute_batch(V5_DDL)?;
    transaction.execute_batch("DROP TABLE v5_migration_context;")
}

fn apply_and_record_v5(
    transaction: &Transaction<'_>,
    applied_unix_ms: i64,
) -> rusqlite::Result<()> {
    apply_v5(transaction, applied_unix_ms)?;
    transaction.execute(
        "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (5, ?1)",
        [applied_unix_ms],
    )?;
    Ok(())
}

fn apply_and_record_v6(
    transaction: &Transaction<'_>,
    applied_unix_ms: i64,
) -> rusqlite::Result<()> {
    transaction.execute(
        "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (6, ?1)",
        [applied_unix_ms],
    )?;
    Ok(())
}

/// Completes the v3→v4 parent repair only after the authoritative source has
/// been read and validated outside the destination transaction.
pub fn migrate_v3_to_v4(
    connection: &mut Connection,
    applied_unix_ms: i64,
    parent_snapshot: &[(String, Option<String>)],
) -> rusqlite::Result<()> {
    let version = connection.query_row("SELECT MAX(version) FROM schema_migration", [], |row| {
        row.get::<_, i64>(0)
    })?;
    if version == VERSION {
        return Ok(());
    }
    if version == 4 {
        return migrate_internal(connection, applied_unix_ms, false);
    }
    if version != 3 {
        return Err(rusqlite::Error::InvalidQuery);
    }
    migrate_v3_to_v4_internal(connection, applied_unix_ms, parent_snapshot, false)
}

#[cfg(test)]
fn migrate_v3_to_v4_with_failure(
    connection: &mut Connection,
    applied_unix_ms: i64,
    parent_snapshot: &[(String, Option<String>)],
) -> rusqlite::Result<()> {
    migrate_v3_to_v4_internal(connection, applied_unix_ms, parent_snapshot, true)
}

fn migrate_v3_to_v4_internal(
    connection: &mut Connection,
    applied_unix_ms: i64,
    parent_snapshot: &[(String, Option<String>)],
    fail_after_parent_update: bool,
) -> rusqlite::Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute_batch(V4_DDL)?;
    transaction.execute_batch(
        "CREATE TEMP TABLE parent_repair_source(
             session_id TEXT PRIMARY KEY,
             parent_session_id TEXT
         )",
    )?;
    for (session_id, parent_id) in parent_snapshot {
        transaction.execute(
            "INSERT INTO parent_repair_source(session_id,parent_session_id) VALUES (?1,?2)",
            rusqlite::params![session_id, parent_id],
        )?;
    }
    transaction.execute(
        "UPDATE intent_session
         SET parent_session_id = (
             SELECT parent_session_id FROM parent_repair_source
             WHERE parent_repair_source.session_id = intent_session.session_id
         )
         WHERE session_id IN (SELECT session_id FROM parent_repair_source)",
        [],
    )?;
    if fail_after_parent_update {
        return Err(rusqlite::Error::InvalidQuery);
    }
    transaction.execute_batch("DROP TABLE parent_repair_source")?;
    transaction.execute(
        "INSERT INTO import_marker(name,source_path,source_sha256,completed_unix_ms)
         VALUES ('parent-relationships-v4', '<opencode-session-parent-edges>', NULL, ?1)",
        [applied_unix_ms],
    )?;
    transaction.execute(
        "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (4, ?1)",
        [applied_unix_ms],
    )?;
    transaction.commit()
}

#[cfg(test)]
fn migrate_with_failure(connection: &mut Connection, applied_unix_ms: i64) -> rusqlite::Result<()> {
    migrate_internal(connection, applied_unix_ms, true)
}

fn migrate_internal(
    connection: &mut Connection,
    applied_unix_ms: i64,
    fail_before_final_rename: bool,
) -> rusqlite::Result<()> {
    connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
    let migration_table = connection
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'schema_migration'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if migration_table.is_none() {
        connection.execute_batch("PRAGMA journal_mode=WAL;")?;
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
        finalize_event_schema(&transaction, fail_before_final_rename)?;
        transaction.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (3, ?1)",
            [applied_unix_ms],
        )?;
        transaction.execute_batch(V4_DDL)?;
        transaction.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (4, ?1)",
            [applied_unix_ms],
        )?;
        apply_and_record_v5(&transaction, applied_unix_ms)?;
        apply_and_record_v6(&transaction, applied_unix_ms)?;
        return transaction.commit();
    }

    let version = connection
        .query_row("SELECT MAX(version) FROM schema_migration", [], |row| {
            row.get::<_, i64>(0)
        })
        .optional()?;
    if version == Some(3) {
        let has_intent_rows: bool =
            connection.query_row("SELECT EXISTS(SELECT 1 FROM intent_session)", [], |row| {
                row.get(0)
            })?;
        if has_intent_rows {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    connection.execute_batch("PRAGMA journal_mode=WAL;")?;
    match version {
        Some(1) => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute_batch(V2_DDL)?;
            transaction.execute(
                "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (2, ?1)",
                [applied_unix_ms],
            )?;
            finalize_event_schema(&transaction, fail_before_final_rename)?;
            transaction.execute(
                "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (3, ?1)",
                [applied_unix_ms],
            )?;
            transaction.execute_batch(V4_DDL)?;
            transaction.execute(
                "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (4, ?1)",
                [applied_unix_ms],
            )?;
            apply_and_record_v5(&transaction, applied_unix_ms)?;
            apply_and_record_v6(&transaction, applied_unix_ms)?;
            transaction.commit()
        }
        Some(2) => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute_batch(IMPORT_SOURCE_DDL)?;
            finalize_event_schema(&transaction, fail_before_final_rename)?;
            transaction.execute(
                "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (3, ?1)",
                [applied_unix_ms],
            )?;
            transaction.execute_batch(V4_DDL)?;
            transaction.execute(
                "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (4, ?1)",
                [applied_unix_ms],
            )?;
            apply_and_record_v5(&transaction, applied_unix_ms)?;
            apply_and_record_v6(&transaction, applied_unix_ms)?;
            transaction.commit()
        }
        Some(3) => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute_batch(V4_DDL)?;
            transaction.execute(
                "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (4, ?1)",
                [applied_unix_ms],
            )?;
            apply_and_record_v5(&transaction, applied_unix_ms)?;
            apply_and_record_v6(&transaction, applied_unix_ms)?;
            transaction.commit()
        }
        Some(4) => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            apply_and_record_v5(&transaction, applied_unix_ms)?;
            apply_and_record_v6(&transaction, applied_unix_ms)?;
            transaction.commit()
        }
        Some(5) => {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            apply_and_record_v6(&transaction, applied_unix_ms)?;
            transaction.commit()
        }
        Some(VERSION) => Ok(()),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

fn finalize_event_schema(
    transaction: &Transaction<'_>,
    fail_before_final_rename: bool,
) -> rusqlite::Result<()> {
    transaction.execute_batch(
        "CREATE TEMP TABLE e5_obsolete_source AS
           SELECT publisher_id, publisher_generation FROM publisher_source
           WHERE NOT EXISTS (
             SELECT 1 FROM event_source
             WHERE event_source.publisher_id = publisher_source.publisher_id
               AND event_source.publisher_generation = publisher_source.publisher_generation
           );
         CREATE TEMP TABLE e5_obsolete_session AS
           SELECT DISTINCT binding.session_id
           FROM binding JOIN e5_obsolete_source AS source
             ON source.publisher_id = binding.publisher_id
            AND source.publisher_generation = binding.publisher_generation;",
    )?;
    transaction.execute(
        "DELETE FROM semantic_request
         WHERE EXISTS (
           SELECT 1 FROM e5_obsolete_source AS source
           WHERE source.publisher_id = semantic_request.publisher_id
             AND source.publisher_generation = semantic_request.publisher_generation
         )",
        [],
    )?;
    transaction.execute(
        "DELETE FROM semantic_item
         WHERE EXISTS (
           SELECT 1 FROM e5_obsolete_source AS source
           WHERE source.publisher_id = semantic_item.publisher_id
             AND source.publisher_generation = semantic_item.publisher_generation
         )",
        [],
    )?;
    transaction.execute(
        "UPDATE intent_session SET restore_eligible = 0
         WHERE session_id IN (SELECT session_id FROM e5_obsolete_session)
           AND NOT EXISTS (
             SELECT 1 FROM binding
             JOIN event_source ON event_source.publisher_id = binding.publisher_id
                              AND event_source.publisher_generation = binding.publisher_generation
             WHERE binding.session_id = intent_session.session_id
               AND binding.state = 'active'
           )",
        [],
    )?;
    transaction.execute(
        "DELETE FROM binding
         WHERE EXISTS (
           SELECT 1 FROM e5_obsolete_source AS source
           WHERE source.publisher_id = binding.publisher_id
             AND source.publisher_generation = binding.publisher_generation
         )",
        [],
    )?;
    transaction.execute(
        "UPDATE publisher_source SET max_accepted_seq = 0
         WHERE EXISTS (
           SELECT 1 FROM e5_obsolete_source AS source
           WHERE source.publisher_id = publisher_source.publisher_id
             AND source.publisher_generation = publisher_source.publisher_generation
         )",
        [],
    )?;
    transaction.execute(
        "UPDATE projection_meta SET revision = 0, material_hash = ''
         WHERE id = 1 AND EXISTS (SELECT 1 FROM e5_obsolete_source)",
        [],
    )?;
    if fail_before_final_rename {
        return Err(rusqlite::Error::InvalidQuery);
    }
    transaction.execute_batch(
        "ALTER TABLE binding RENAME COLUMN inventory_seq TO event_seq;
         ALTER TABLE semantic_item RENAME TO materialized_session;
         ALTER TABLE materialized_session RENAME COLUMN inventory_seq TO event_seq;
         DROP INDEX ix_semantic_parent;
         CREATE INDEX ix_materialized_parent ON materialized_session(publisher_id,publisher_generation,parent_session_id);
         DROP TABLE e5_obsolete_session;
         DROP TABLE e5_obsolete_source;",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        migrate, migrate_v3_to_v4, migrate_v3_to_v4_with_failure, migrate_with_failure, V1_DDL,
        V2_DDL,
    };
    use rusqlite::{params, Connection};

    use crate::import::read_parent_snapshot;

    fn v3_parent_fixture() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(V1_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (1, 1)",
            [],
        )
        .unwrap();
        db.execute_batch(V2_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (2, 2)",
            [],
        )
        .unwrap();
        {
            let transaction = db.transaction().unwrap();
            super::finalize_event_schema(&transaction, false).unwrap();
            transaction.commit().unwrap();
        }
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (3, 3)",
            [],
        )
        .unwrap();
        db.execute_batch(
            "INSERT INTO intent_session(session_id,status,priority,profile,cwd,title,project,created_unix_ms,updated_unix_ms)
             VALUES ('root','closed',7,'gen','/root','Root','/root',1,2),
                    ('child','open',3,'personal','/child','', '',3,4),
                    ('orphan','open',2,'personal','/orphan','Orphan','/orphan',5,6);
             INSERT INTO publisher_source VALUES ('publisher','generation',9);
             INSERT INTO event_source VALUES ('publisher','generation');
             INSERT INTO opencode_incarnation VALUES ('boot',1,1,'opencode');
             INSERT INTO kitty_incarnation VALUES ('boot',2,2,'kitty');
             INSERT INTO materialized_session(publisher_id,publisher_generation,session_id,parent_session_id,status,pending_permission,pending_question,event_seq)
             VALUES ('publisher','generation','root',NULL,'idle',0,0,9);
             INSERT INTO binding(session_id,op_boot_id,op_pid,op_starttime_ticks,kitty_boot_id,kitty_pid,kitty_starttime_ticks,publisher_id,publisher_generation,association_generation,state,restore_eligible,event_seq)
             VALUES ('root','boot',1,1,'boot',2,2,'publisher','generation',1,'active',1,9);
             INSERT INTO projection_meta VALUES (1,4,'hash');",
        )
        .unwrap();
        db
    }

    #[test]
    fn v4_to_v5_preserves_bindings_and_adds_bounded_lifecycle_evidence_idempotently() {
        let mut db = v3_parent_fixture();
        migrate_v3_to_v4(&mut db, 10, &[("root".into(), None)]).unwrap();
        db.execute_batch(
            "INSERT INTO intent_session(session_id,created_unix_ms,updated_unix_ms)
                 VALUES ('legacy-dead',1,2),('legacy-superseded',1,2);
             INSERT INTO publisher_source VALUES
                 ('dead-publisher','generation',4),
                 ('superseded-publisher','generation',5);
             INSERT INTO event_source VALUES
                 ('dead-publisher','generation'),
                 ('superseded-publisher','generation');
             INSERT INTO opencode_incarnation VALUES
                 ('boot',3,3,'opencode'),('boot',5,5,'opencode');
             INSERT INTO kitty_incarnation VALUES
                 ('boot',4,4,'kitty'),('boot',6,6,'kitty');
             INSERT INTO binding(session_id,op_boot_id,op_pid,op_starttime_ticks,
                 kitty_boot_id,kitty_pid,kitty_starttime_ticks,publisher_id,
                 publisher_generation,association_generation,state,restore_eligible,event_seq)
               VALUES
                 ('legacy-dead','boot',3,3,'boot',4,4,'dead-publisher','generation',2,'dead',1,4),
                 ('legacy-superseded','boot',5,5,'boot',6,6,'superseded-publisher','generation',3,'superseded',0,5);",
        )
        .unwrap();

        migrate(&mut db, 20).unwrap();
        migrate(&mut db, 30).unwrap();

        assert_eq!(
            db.prepare("SELECT version FROM schema_migration ORDER BY version")
                .unwrap()
                .query_map([], |row| row.get::<_, i64>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            vec![1, 2, 3, 4, 5, 6]
        );
        assert_eq!(
            db.prepare(
                "SELECT session_id,state,dead_at_unix_ms,dead_reason
                 FROM binding ORDER BY binding_id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
            vec![
                ("root".into(), "active".into(), None, None),
                (
                    "legacy-dead".into(),
                    "dead".into(),
                    Some(20),
                    Some("legacy_migration".into()),
                ),
                ("legacy-superseded".into(), "superseded".into(), None, None),
            ]
        );
        assert_eq!(
            db.query_row(
                "SELECT state,event_seq,detached_at_unix_ms,detach_deadline_unix_ms,
                        detach_reason,replaced_at_unix_ms,replacement_reason,
                        dead_at_unix_ms,dead_reason
                 FROM binding WHERE session_id='root'",
                [],
                |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                )),
            )
            .unwrap(),
            ("active".into(), 9, None, None, None, None, None, None, None)
        );
        db.execute(
            "UPDATE binding SET state='detached',detached_at_unix_ms=100,
                    detach_deadline_unix_ms=5100,detach_reason='generic_dispose'
             WHERE session_id='root'",
            [],
        )
        .unwrap();
        assert!(db
            .execute(
                "UPDATE binding SET detach_reason='unbounded-text' WHERE session_id='root'",
                [],
            )
            .is_err());
        assert!(db
            .execute(
                "INSERT INTO binding(session_id,op_boot_id,op_pid,op_starttime_ticks,
                    kitty_boot_id,kitty_pid,kitty_starttime_ticks,publisher_id,
                    publisher_generation,association_generation,state,restore_eligible,event_seq)
                 VALUES ('root','boot',1,1,'boot',2,2,'publisher','generation',2,'active',1,10)",
                [],
            )
            .is_err());
    }

    #[test]
    fn v4_to_v5_failure_rolls_back_schema_and_version_for_full_retry() {
        let mut db = v3_parent_fixture();
        migrate_v3_to_v4(&mut db, 10, &[("root".into(), None)]).unwrap();
        db.execute_batch("ALTER TABLE binding RENAME COLUMN event_seq TO incompatible_seq;")
            .unwrap();

        assert!(migrate(&mut db, 20).is_err());
        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            4
        );
        assert!(db
            .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='binding'")
            .unwrap()
            .exists([])
            .unwrap());
        assert!(!db
            .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='binding_v4'")
            .unwrap()
            .exists([])
            .unwrap());
    }

    #[test]
    fn v3_parent_repair_commits_schema_data_marker_and_version_together() {
        let mut db = v3_parent_fixture();
        let snapshot = vec![
            ("root".to_owned(), None),
            ("child".to_owned(), Some("root".to_owned())),
            ("orphan".to_owned(), Some("missing".to_owned())),
        ];

        migrate_v3_to_v4(&mut db, 10, &snapshot).unwrap();

        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            4
        );
        assert_eq!(
            db.query_row(
                "SELECT parent_session_id FROM intent_session WHERE session_id='child'",
                [],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap(),
            Some("root".into())
        );
        assert_eq!(
            db.query_row(
                "SELECT status,priority,profile,title,project FROM intent_session WHERE session_id='root'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?)),
            )
            .unwrap(),
            ("closed".into(), 7, "gen".into(), "Root".into(), "/root".into())
        );
        assert_eq!(
            db.query_row(
                "SELECT revision,material_hash FROM projection_meta",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            )
            .unwrap(),
            (4, "hash".into())
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM import_marker WHERE name='parent-relationships-v4'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    #[test]
    fn v3_parent_repair_rolls_back_all_schema_and_data_on_write_failure_then_retries() {
        let mut db = v3_parent_fixture();
        let snapshot = vec![("child".to_owned(), Some("root".to_owned()))];

        assert!(migrate_v3_to_v4_with_failure(&mut db, 10, &snapshot).is_err());
        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            3
        );
        assert!(!db
            .prepare("SELECT 1 FROM sqlite_master WHERE type='index' AND name='ix_intent_parent'")
            .unwrap()
            .exists([])
            .unwrap());
        assert_eq!(
            db.query_row(
                "SELECT parent_session_id FROM intent_session WHERE session_id='child'",
                [],
                |row| row.get::<_, Option<String>>(0)
            )
            .unwrap(),
            None
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM import_marker WHERE name='parent-relationships-v4'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );

        migrate_v3_to_v4(&mut db, 11, &snapshot).unwrap();
        migrate_v3_to_v4(&mut db, 12, &[]).unwrap();
        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            6
        );
    }

    #[test]
    fn unprepared_v3_with_intent_cannot_be_opened_as_a_ready_v4_database() {
        let mut db = v3_parent_fixture();

        assert!(migrate(&mut db, 10).is_err());
        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            3
        );
        assert!(!db
            .prepare("SELECT 1 FROM sqlite_master WHERE type='index' AND name='ix_intent_parent'")
            .unwrap()
            .exists([])
            .unwrap());
    }

    #[test]
    fn real_v3_file_and_wal_source_complete_parent_repair_without_live_authority() {
        let suffix = format!("{}-{}", std::process::id(), 1);
        let destination_path = std::env::temp_dir().join(format!("reconciler-v3-{suffix}.db"));
        let source_path = std::env::temp_dir().join(format!("opencode-wal-{suffix}.db"));
        let in_memory = v3_parent_fixture();
        in_memory
            .execute("VACUUM INTO ?1", [&destination_path.to_string_lossy()])
            .unwrap();
        drop(in_memory);

        let source = Connection::open(&source_path).unwrap();
        source
            .execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA wal_autocheckpoint=0;
                 CREATE TABLE migration(id TEXT PRIMARY KEY, time_completed INTEGER NOT NULL);
                 INSERT INTO migration VALUES ('20260510033149_session_usage',1);
                 CREATE TABLE session(id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL,
                   title TEXT NOT NULL, cost REAL NOT NULL, time_created INTEGER NOT NULL,
                   time_updated INTEGER NOT NULL);
                 INSERT INTO session VALUES ('root',NULL,'/root','',0,1,2),
                   ('child','root','/child','Child',0,3,4),
                   ('orphan','missing','/orphan','',0,5,6);",
            )
            .unwrap();
        let snapshot = read_parent_snapshot(&source_path).unwrap();
        assert!(source_path
            .with_file_name(format!(
                "{}-wal",
                source_path.file_name().unwrap().to_string_lossy()
            ))
            .exists());

        let mut destination = Connection::open(&destination_path).unwrap();
        migrate_v3_to_v4(&mut destination, 10, &snapshot).unwrap();
        assert_eq!(
            destination
                .query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            4
        );
        assert_eq!(
            destination
                .query_row(
                    "SELECT parent_session_id FROM intent_session WHERE session_id='child'",
                    [],
                    |row| row.get::<_, Option<String>>(0)
                )
                .unwrap(),
            Some("root".into())
        );
        assert_eq!(
            destination
                .query_row(
                    "SELECT parent_session_id FROM intent_session WHERE session_id='orphan'",
                    [],
                    |row| row.get::<_, Option<String>>(0),
                )
                .unwrap(),
            Some("missing".into())
        );
        assert_eq!(
            destination
                .query_row("SELECT COUNT(*) FROM binding", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
        drop(destination);
        drop(source);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(destination_path.with_file_name(format!(
                "{}{}",
                destination_path.file_name().unwrap().to_string_lossy(),
                suffix
            )));
            let _ = std::fs::remove_file(source_path.with_file_name(format!(
                "{}{}",
                source_path.file_name().unwrap().to_string_lossy(),
                suffix
            )));
        }
    }

    #[test]
    fn migration_creates_the_final_contract_once_with_required_constraints_and_indexes() {
        let mut db = Connection::open_in_memory().unwrap();

        migrate(&mut db, 100).unwrap();
        migrate(&mut db, 200).unwrap();

        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM schema_migration", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            6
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
        for expected in "ix_binding_state ix_binding_workspace ix_intent_list ix_intent_priority ix_materialized_parent ux_active_kitty ux_active_opencode ux_active_session ux_active_x11".split_whitespace() {
            assert!(
                indexes.contains(&expected.to_string()),
                "missing {expected}"
            );
        }
        assert!(db
            .prepare("SELECT 1 FROM sqlite_master WHERE type='index' AND name='ix_intent_parent'")
            .unwrap()
            .exists([])
            .unwrap());
    }

    #[test]
    fn v5_to_v6_records_compatibility_without_creating_repair_manifest() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db, 10).unwrap();
        db.execute("DELETE FROM schema_migration WHERE version = 6", [])
            .unwrap();

        migrate(&mut db, 20).unwrap();
        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            6
        );
        assert!(!db
            .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='repair_manifest'")
            .unwrap()
            .exists([])
            .unwrap());
    }

    #[test]
    fn existing_v6_repair_manifest_is_preserved_as_legacy_state() {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db, 10).unwrap();
        db.execute(
            "INSERT INTO import_marker(name,source_path,source_sha256,completed_unix_ms)
             VALUES ('retained-repair','audit','hash',21)",
            [],
        )
        .unwrap();
        db.execute_batch(
            "CREATE TABLE repair_manifest(
               marker_name TEXT PRIMARY KEY REFERENCES import_marker(name),
               canonical_payload TEXT NOT NULL,
               manifest_sha256 TEXT NOT NULL,
               root_count INTEGER NOT NULL,
               edge_count INTEGER NOT NULL
             );",
        )
        .unwrap();
        db.execute(
            "INSERT INTO repair_manifest(marker_name,canonical_payload,manifest_sha256,root_count,edge_count)
             VALUES ('retained-repair','payload','hash',4,4)",
            [],
        )
        .unwrap();

        migrate(&mut db, 30).unwrap();
        migrate(&mut db, 40).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT canonical_payload,manifest_sha256,root_count,edge_count
                 FROM repair_manifest WHERE marker_name='retained-repair'",
                [],
                |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?
                )),
            )
            .unwrap(),
            ("payload".into(), "hash".into(), 4, 4)
        );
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
            vec![1, 2, 3, 4, 5, 6]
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
        db.execute_batch(V1_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (1, 1)",
            [],
        )
        .unwrap();
        db.execute_batch(super::V2_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (2, 2)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO intent_session(session_id, title, project, created_unix_ms, updated_unix_ms)
             VALUES ('historical', 'Historical', '/old', 1, 2)",
            [],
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
            6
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

    #[test]
    fn migration_creates_the_final_event_materialized_schema_without_legacy_inventory_columns() {
        let mut db = Connection::open_in_memory().unwrap();

        migrate(&mut db, 100).unwrap();

        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            6
        );
        for (table, expected) in [
            ("materialized_session", true),
            ("semantic_item", false),
            ("event_source", true),
        ] {
            let exists: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(exists, expected, "unexpected table state for {table}");
        }
        for (table, column) in [
            ("binding", "event_seq"),
            ("materialized_session", "event_seq"),
        ] {
            assert!(db
                .prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name=?2")
                .unwrap()
                .exists([table, column])
                .unwrap());
        }
        for (table, column) in [
            ("binding", "inventory_seq"),
            ("materialized_session", "inventory_seq"),
        ] {
            assert!(!db
                .prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name=?2")
                .unwrap()
                .exists([table, column])
                .unwrap());
        }
    }

    #[test]
    fn migration_discards_pre_event_materialization_but_preserves_event_rows_and_intent() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(V1_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (1, 10)",
            [],
        )
        .unwrap();
        db.execute_batch(super::V2_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (2, 20)",
            [],
        )
        .unwrap();
        db.execute_batch(
            "INSERT INTO publisher_source(publisher_id,publisher_generation,max_accepted_seq)
                 VALUES ('legacy','g',7),('event','g',8);
             INSERT INTO intent_session(session_id,title,project,created_unix_ms,updated_unix_ms)
                 VALUES ('legacy-session','Legacy','/legacy',1,2),('event-session','Event','/event',1,2);
             INSERT INTO semantic_item(publisher_id,publisher_generation,session_id,status,pending_permission,pending_question,inventory_seq)
                 VALUES ('legacy','g','legacy-session','busy',0,0,7),('event','g','event-session','idle',0,0,8);
             INSERT INTO event_source(publisher_id,publisher_generation) VALUES ('event','g');",
        )
        .unwrap();

        migrate(&mut db, 30).unwrap();

        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM materialized_session", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT session_id,status,event_seq FROM materialized_session",
                [],
                |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?
                )),
            )
            .unwrap(),
            ("event-session".into(), "idle".into(), 8)
        );
        assert_eq!(
            db.query_row(
                "SELECT title,project,restore_eligible FROM intent_session WHERE session_id='legacy-session'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)),
            )
            .unwrap(),
            ("Legacy".into(), "/legacy".into(), 0)
        );
    }

    #[test]
    fn migration_failure_rolls_back_legacy_cleanup_and_version() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(V1_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (1, 10)",
            [],
        )
        .unwrap();
        db.execute_batch(super::V2_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (2, 20)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO publisher_source(publisher_id,publisher_generation,max_accepted_seq) VALUES ('legacy','g',7)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO intent_session(session_id,created_unix_ms,updated_unix_ms) VALUES ('legacy-session',1,2)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO semantic_item(publisher_id,publisher_generation,session_id,status,pending_permission,pending_question,inventory_seq) VALUES ('legacy','g','legacy-session','busy',0,0,7)",
            [],
        )
        .unwrap();

        assert!(migrate_with_failure(&mut db, 30).is_err());
        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            2
        );
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM semantic_item", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        migrate(&mut db, 40).unwrap();
        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            6
        );
    }

    fn v2_database_with_mixed_sources() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        seed_v2_mixed_sources(&db);
        db
    }

    fn seed_v2_mixed_sources(db: &Connection) {
        db.execute_batch(V1_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (1, 10)",
            [],
        )
        .unwrap();
        db.execute_batch(super::V2_DDL).unwrap();
        db.execute(
            "INSERT INTO schema_migration(version, applied_unix_ms) VALUES (2, 20)",
            [],
        )
        .unwrap();
        db.execute_batch(
            "INSERT INTO publisher_source VALUES ('legacy','generation',77),('event','generation',88);
             INSERT INTO intent_session(session_id,status,priority,profile,cwd,title,project,branch,cost,preferred_restore_workspace,preferred_restore_monitor,restore_eligible,created_unix_ms,updated_unix_ms)
                 VALUES ('legacy-session','open',4,'personal','/legacy','Legacy','/legacy','old',2.5,7,'DP-1',1,1,2),
                        ('event-session','open',5,'personal','/event','Event','/event','main',3.5,3,'DP-2',1,1,2);
             INSERT INTO opencode_incarnation VALUES ('boot',10,100,'opencode'),('boot',11,101,'opencode');
             INSERT INTO kitty_incarnation VALUES ('boot',20,200,'kitty'),('boot',21,201,'kitty');
             INSERT INTO binding(binding_id,session_id,op_boot_id,op_pid,op_starttime_ticks,kitty_boot_id,kitty_pid,kitty_starttime_ticks,publisher_id,publisher_generation,association_generation,state,restore_eligible,inventory_seq,x11_window,i3_mark,workspace,monitor)
                 VALUES (1,'legacy-session','boot',10,100,'boot',20,200,'legacy','generation',1,'active',1,77,900,'oc_legacy',7,'DP-1'),
                        (2,'event-session','boot',11,101,'boot',21,201,'event','generation',2,'active',1,88,901,'oc_event',3,'DP-2');
             INSERT INTO semantic_item(publisher_id,publisher_generation,session_id,status,pending_permission,pending_question,inventory_seq)
                 VALUES ('legacy','generation','legacy-session','busy',1,0,77),('event','generation','event-session','idle',0,1,88);
             INSERT INTO semantic_request VALUES ('legacy','generation','legacy-session','permission','old-request',77),('event','generation','event-session','question','event-request',88);
             INSERT INTO event_source VALUES ('event','generation');
             INSERT INTO projection_meta VALUES (1,42,'stale-material-hash');",
        )
        .unwrap();
    }

    #[test]
    fn migration_neutralizes_obsolete_source_authority_but_preserves_event_source_and_intent() {
        let mut db = v2_database_with_mixed_sources();
        migrate(&mut db, 30).unwrap();

        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM binding WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT max_accepted_seq FROM publisher_source WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM materialized_session WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM semantic_request WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row("SELECT title,project,branch,cost,preferred_restore_workspace,preferred_restore_monitor,restore_eligible FROM intent_session WHERE session_id='legacy-session'", [], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, f64>(3)?, row.get::<_, Option<i64>>(4)?, row.get::<_, Option<String>>(5)?, row.get::<_, i64>(6)?))).unwrap(),
            ("Legacy".into(), "/legacy".into(), "old".into(), 2.5, Some(7), Some("DP-1".into()), 0)
        );
        assert_eq!(
            db.query_row("SELECT event_seq,x11_window,i3_mark,workspace,monitor,restore_eligible FROM binding WHERE publisher_id='event'", [], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?, row.get::<_, String>(4)?, row.get::<_, i64>(5)?))).unwrap(),
            (88, 901, "oc_event".into(), 3, "DP-2".into(), 1)
        );
        assert_eq!(
            db.query_row(
                "SELECT status,event_seq FROM materialized_session WHERE publisher_id='event'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            )
            .unwrap(),
            ("idle".into(), 88)
        );
        assert_eq!(
            db.query_row(
                "SELECT max_accepted_seq FROM publisher_source WHERE publisher_id='event'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            88
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM semantic_request WHERE publisher_id='event'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT revision,material_hash FROM projection_meta WHERE id=1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            )
            .unwrap(),
            (0, "".into())
        );
        assert_eq!(
            db.prepare("PRAGMA foreign_key_check")
                .unwrap()
                .query_map([], |_| Ok(()))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn restored_actor_cannot_reload_pre_event_bindings_or_project_stale_slots() {
        let path = std::env::temp_dir().join(format!(
            "session-reconciler-e5-restore-{}-{}.db",
            std::process::id(),
            1
        ));
        let mut db = Connection::open(&path).unwrap();
        seed_v2_mixed_sources(&db);
        migrate(&mut db, 30).unwrap();
        drop(db);

        let store = crate::store::Store::open(&path, 40).unwrap();
        let mut actor = crate::actor::Actor::restore(store, "generation-after-migration").unwrap();
        assert!(actor
            .liveness_candidates()
            .iter()
            .all(|binding| binding.session_id != "legacy-session"));
        assert!(actor.restore_candidates().unwrap().is_empty());
        assert!(actor
            .projection(crate::actor::Timestamp {
                monotonic_seconds: 0,
                unix_ms: 40,
            })
            .unwrap()
            .slots
            .is_empty());

        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn migration_failure_rolls_back_source_neutralization_and_retry_is_idempotent() {
        let mut db = v2_database_with_mixed_sources();
        assert!(migrate_with_failure(&mut db, 30).is_err());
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
                "SELECT COUNT(*) FROM binding WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT max_accepted_seq FROM publisher_source WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            77
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM semantic_item WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM semantic_request WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT restore_eligible FROM intent_session WHERE session_id='legacy-session'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        assert_eq!(
            db.query_row(
                "SELECT revision,material_hash FROM projection_meta WHERE id=1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            )
            .unwrap(),
            (42, "stale-material-hash".into())
        );
        migrate(&mut db, 40).unwrap();
        migrate(&mut db, 50).unwrap();
        assert_eq!(
            db.query_row("SELECT MAX(version) FROM schema_migration", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            6
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM binding WHERE publisher_id='legacy'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
    }
}
