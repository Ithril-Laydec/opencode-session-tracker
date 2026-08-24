use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use rusqlite::Connection;
use session_reconciler::import::{read_session_titles, OpenCodeSourceError, TitleSourceFailure};

fn source_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "session-reconciler-title-resolution-{}-{}.db",
        std::process::id(),
        std::thread::current().name().unwrap_or("test")
    ))
}

fn remove_source(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(path.with_file_name(format!(
            "{}{}",
            path.file_name().unwrap().to_string_lossy(),
            suffix
        )));
    }
}

fn create_source(path: &Path) -> Connection {
    let database = Connection::open(path).unwrap();
    database
        .execute_batch(
            "CREATE TABLE migration(id TEXT PRIMARY KEY, time_completed INTEGER NOT NULL);
             INSERT INTO migration VALUES ('20260510033149_session_usage', 1);
             CREATE TABLE session(
                 id TEXT PRIMARY KEY,
                 parent_id TEXT,
                 directory TEXT NOT NULL,
                 title TEXT NOT NULL,
                 cost REAL NOT NULL DEFAULT 0,
                 time_created INTEGER NOT NULL,
                 time_updated INTEGER NOT NULL
             );",
        )
        .unwrap();
    database
}

#[test]
fn resolves_multiple_existing_session_titles_in_one_read_only_operation() {
    let path = source_path();
    let database = create_source(&path);
    database
        .execute_batch(
            "INSERT INTO session VALUES
                 ('ses-alpha', NULL, '/alpha', 'Alpha title', 0, 1, 1),
                 ('ses-bravo', NULL, '/bravo', 'Bravo title', 0, 2, 2),
                 ('ses-charlie', NULL, '/charlie', 'Charlie title', 0, 3, 3);",
        )
        .unwrap();
    drop(database);
    let source_before = fs::read(&path).unwrap();

    let titles = read_session_titles(
        &path,
        &BTreeSet::from([
            "ses-charlie".to_owned(),
            "ses-alpha".to_owned(),
            "ses-bravo".to_owned(),
        ]),
    )
    .unwrap();

    assert_eq!(
        titles,
        BTreeMap::from([
            ("ses-alpha".to_owned(), "Alpha title".to_owned()),
            ("ses-bravo".to_owned(), "Bravo title".to_owned()),
            ("ses-charlie".to_owned(), "Charlie title".to_owned()),
        ])
    );
    assert_eq!(fs::read(&path).unwrap(), source_before);
    remove_source(&path);
}

#[test]
fn omits_a_requested_id_that_is_absent_from_an_otherwise_valid_source() {
    let path = source_path();
    let database = create_source(&path);
    database
        .execute_batch(
            "INSERT INTO session VALUES
                 ('ses-present', NULL, '/present', 'Present title', 0, 1, 1);",
        )
        .unwrap();
    drop(database);

    let titles = read_session_titles(
        &path,
        &BTreeSet::from(["ses-absent".to_owned(), "ses-present".to_owned()]),
    )
    .unwrap();

    assert_eq!(
        titles,
        BTreeMap::from([("ses-present".to_owned(), "Present title".to_owned())])
    );
    remove_source(&path);
}

#[test]
fn returns_an_authoritative_empty_title_as_an_empty_string_entry() {
    let path = source_path();
    let database = create_source(&path);
    database
        .execute_batch(
            "INSERT INTO session VALUES
                 ('ses-empty', NULL, '/empty', '', 0, 1, 1);",
        )
        .unwrap();
    drop(database);

    let titles = read_session_titles(&path, &BTreeSet::from(["ses-empty".to_owned()])).unwrap();

    assert_eq!(
        titles,
        BTreeMap::from([("ses-empty".to_owned(), String::new())])
    );
    remove_source(&path);
}

#[test]
fn returns_empty_for_an_empty_requested_set_after_opening_a_valid_source() {
    let path = source_path();
    let database = create_source(&path);
    drop(database);

    let titles = read_session_titles(&path, &BTreeSet::new()).unwrap();

    assert!(titles.is_empty());
    remove_source(&path);
}

#[test]
fn reads_a_wal_title_then_releases_its_snapshot_for_an_immediate_truncate_checkpoint() {
    let path = source_path();
    let database = Connection::open(&path).unwrap();
    database
        .execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA wal_autocheckpoint=0;",
        )
        .unwrap();
    database
        .execute_batch(
            "CREATE TABLE migration(id TEXT PRIMARY KEY, time_completed INTEGER NOT NULL);
             INSERT INTO migration VALUES ('20260510033149_session_usage', 1);
             CREATE TABLE session(
                 id TEXT PRIMARY KEY,
                 parent_id TEXT,
                 directory TEXT NOT NULL,
                 title TEXT NOT NULL,
                 cost REAL NOT NULL DEFAULT 0,
                 time_created INTEGER NOT NULL,
                 time_updated INTEGER NOT NULL
             );
             PRAGMA wal_checkpoint(TRUNCATE);
             INSERT INTO session VALUES
                 ('ses-wal', NULL, '/wal', 'WAL title', 0, 1, 1);",
        )
        .unwrap();
    let wal_path = path.with_file_name(format!(
        "{}-wal",
        path.file_name().unwrap().to_string_lossy()
    ));
    assert!(wal_path.exists());
    let schema_before: String = database
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let data_before: (String, String) = database
        .query_row(
            "SELECT id, title FROM session WHERE id = 'ses-wal'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();

    let titles = read_session_titles(&path, &BTreeSet::from(["ses-wal".to_owned()])).unwrap();

    assert_eq!(
        titles,
        BTreeMap::from([("ses-wal".to_owned(), "WAL title".to_owned())])
    );
    database.execute_batch("BEGIN EXCLUSIVE; ROLLBACK").unwrap();
    let checkpoint: (i64, i64, i64) = database
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert_eq!(checkpoint, (0, 0, 0));
    assert_eq!(
        database
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'session'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        schema_before
    );
    assert_eq!(
        database
            .query_row(
                "SELECT id, title FROM session WHERE id = 'ses-wal'",
                [],
                |row| { Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)) }
            )
            .unwrap(),
        data_before
    );
    drop(database);
    remove_source(&path);
}

#[test]
fn releases_its_read_snapshot_so_a_new_call_sees_a_later_source_title() {
    let path = source_path();
    let database = create_source(&path);
    database
        .execute_batch(
            "INSERT INTO session VALUES
                 ('ses-live', NULL, '/live', 'Before update', 0, 1, 1);",
        )
        .unwrap();
    let requested = BTreeSet::from(["ses-live".to_owned()]);

    assert_eq!(
        read_session_titles(&path, &requested).unwrap(),
        BTreeMap::from([("ses-live".to_owned(), "Before update".to_owned())])
    );
    database
        .execute(
            "UPDATE session SET title = 'After update' WHERE id = 'ses-live'",
            [],
        )
        .unwrap();

    assert_eq!(
        read_session_titles(&path, &requested).unwrap(),
        BTreeMap::from([("ses-live".to_owned(), "After update".to_owned())])
    );
    drop(database);
    remove_source(&path);
}

#[test]
fn classifies_a_filesystem_confirmed_missing_title_source_without_sqlite_error_text() {
    let path = source_path();
    remove_source(&path);

    let error =
        read_session_titles(&path, &BTreeSet::from(["ses-missing".to_owned()])).unwrap_err();

    assert_eq!(error.title_source_failure(), TitleSourceFailure::Missing);
}

#[test]
fn classifies_a_real_source_lock_as_busy_without_sqlite_error_text() {
    let path = source_path();
    let database = create_source(&path);
    database.execute_batch("BEGIN EXCLUSIVE").unwrap();

    let error = read_session_titles(&path, &BTreeSet::from(["ses-busy".to_owned()])).unwrap_err();

    assert_eq!(error.title_source_failure(), TitleSourceFailure::Busy);
    database.execute_batch("ROLLBACK").unwrap();
    drop(database);
    remove_source(&path);
}

#[test]
fn classifies_an_invalid_authoritative_title_value_as_an_invalid_row() {
    let path = source_path();
    let database = create_source(&path);
    database
        .execute_batch(
            "INSERT INTO session VALUES
                 ('ses-invalid-title', NULL, '/invalid', CAST('not text' AS BLOB), 0, 1, 1);",
        )
        .unwrap();
    drop(database);

    let error =
        read_session_titles(&path, &BTreeSet::from(["ses-invalid-title".to_owned()])).unwrap_err();

    assert_eq!(error.title_source_failure(), TitleSourceFailure::InvalidRow);
    remove_source(&path);
}

#[test]
fn classifies_an_incompatible_title_schema_without_sqlite_error_text() {
    let path = source_path();
    let database = Connection::open(&path).unwrap();
    database
        .execute_batch(
            "CREATE TABLE migration(id TEXT PRIMARY KEY, time_completed INTEGER NOT NULL);
             INSERT INTO migration VALUES ('20260510033149_session_usage', 1);
             CREATE TABLE session(
                 id TEXT PRIMARY KEY,
                 parent_id TEXT,
                 directory TEXT NOT NULL,
                 title BLOB NOT NULL,
                 cost REAL NOT NULL DEFAULT 0,
                 time_created INTEGER NOT NULL,
                 time_updated INTEGER NOT NULL
             );",
        )
        .unwrap();
    drop(database);

    let error = read_session_titles(&path, &BTreeSet::from(["ses-schema".to_owned()])).unwrap_err();

    assert_eq!(
        error.title_source_failure(),
        TitleSourceFailure::IncompatibleSchema
    );
    remove_source(&path);
}

#[test]
fn classifies_a_corrupt_title_source_as_unavailable() {
    let path = source_path();
    fs::write(&path, b"not a sqlite database").unwrap();

    let error =
        read_session_titles(&path, &BTreeSet::from(["ses-corrupt".to_owned()])).unwrap_err();

    assert_eq!(
        error.title_source_failure(),
        TitleSourceFailure::Unavailable
    );
    remove_source(&path);
}

#[test]
fn classifies_an_unreadable_title_source_as_unavailable() {
    let path = source_path();
    fs::create_dir(&path).unwrap();

    let error =
        read_session_titles(&path, &BTreeSet::from(["ses-unreadable".to_owned()])).unwrap_err();

    assert_eq!(
        error.title_source_failure(),
        TitleSourceFailure::Unavailable
    );
    fs::remove_dir(&path).unwrap();
}

#[test]
fn classifies_ambiguous_sqlite_cannot_open_as_unavailable() {
    let error = OpenCodeSourceError::Sqlite(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
        None,
    ));

    assert_eq!(
        error.title_source_failure(),
        TitleSourceFailure::Unavailable
    );
}
