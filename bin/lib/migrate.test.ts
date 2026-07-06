import { describe, test, expect } from "bun:test"
import { Database } from "bun:sqlite"
import { runMigrations } from "../../plugin"

/**
 * Creates a DB with the OLD schema (pre-derived-state rewrite):
 * missing parent_id, last_busy_at, last_permission_at.
 * Mirrors the original plugin.ts getDb() before phase-04.
 */
function oldSchemaDb(): Database {
  const db = new Database(":memory:")
  db.run("PRAGMA journal_mode=WAL")
  db.run(`
    CREATE TABLE session_status (
      session_id           TEXT PRIMARY KEY,
      project              TEXT NOT NULL,
      title                TEXT DEFAULT '',
      status               TEXT DEFAULT 'open'
                               CHECK(status IN ('open', 'closed', 'reopen', 'stash')),
      created_at           TEXT DEFAULT (datetime('now')),
      updated_at           TEXT DEFAULT (datetime('now')),
      cost                 REAL DEFAULT 0,
      priority             INTEGER DEFAULT 0,
      wait_state           TEXT,
      last_idle_at         TEXT,
      last_user_input_at   TEXT,
      was_busy_since_user  INTEGER DEFAULT 0,
      terminal_open        INTEGER DEFAULT 0,
      kitty_pid            INTEGER,
      i3_mark              TEXT,
      workspace_i3         INTEGER,
      cwd                  TEXT,
      branch               TEXT,
      has_active_children  INTEGER DEFAULT 0
    )
  `)
  // Also create _debug_log as the old plugin did
  db.run("CREATE TABLE IF NOT EXISTS _debug_log(id INTEGER PRIMARY KEY, ts TEXT, msg TEXT, created_at TEXT DEFAULT (datetime('now')))")
  return db
}

describe("Phase 04 — runMigrations", () => {
  test("migrates old schema: new columns exist, existing rows preserved", () => {
    const db = oldSchemaDb()

    // Insert 2 rows with workspace_i3/priority — the context we must NOT lose
    db.run(
      `INSERT INTO session_status (session_id, project, workspace_i3, priority)
       VALUES ('s1', '/proj1', 3, 10)`,
    )
    db.run(
      `INSERT INTO session_status (session_id, project, workspace_i3, priority)
       VALUES ('s2', '/proj2', 5, 20)`,
    )

    // Run migration
    runMigrations(db)

    // New columns must exist
    const cols = db.query("PRAGMA table_info(session_status)").all() as Array<{ name: string }>
    const names = cols.map((c) => c.name)
    expect(names).toContain("parent_id")
    expect(names).toContain("last_busy_at")
    expect(names).toContain("last_permission_at")

    // Original rows must be intact
    const r1 = db.query("SELECT workspace_i3, priority FROM session_status WHERE session_id = 's1'").get() as { workspace_i3: number; priority: number }
    const r2 = db.query("SELECT workspace_i3, priority FROM session_status WHERE session_id = 's2'").get() as { workspace_i3: number; priority: number }
    expect(r1.workspace_i3).toBe(3)
    expect(r1.priority).toBe(10)
    expect(r2.workspace_i3).toBe(5)
    expect(r2.priority).toBe(20)
  })

  test("runMigrations is idempotent (2 calls don't throw)", () => {
    const db = oldSchemaDb()
    expect(() => runMigrations(db)).not.toThrow()
    expect(() => runMigrations(db)).not.toThrow()
  })

  test("after runMigrations, SELECT wait_state FROM session_state doesn't throw (view created)", () => {
    const db = oldSchemaDb()
    runMigrations(db)
    expect(() => {
      db.query("SELECT wait_state FROM session_state").all()
    }).not.toThrow()
  })

  test("on fresh DB (no table), runMigrations creates table + indexes + view", () => {
    const db = new Database(":memory:")
    expect(() => runMigrations(db)).not.toThrow()

    // Table exists
    const tableRow = db
      .query("SELECT name FROM sqlite_master WHERE type='table' AND name='session_status'")
      .get() as { name: string } | null
    expect(tableRow?.name).toBe("session_status")

    // Index exists
    const idxRow = db
      .query("SELECT name FROM sqlite_master WHERE type='index' AND name='idx_parent_id'")
      .get() as { name: string } | null
    expect(idxRow?.name).toBe("idx_parent_id")

    // View exists and is queryable
    expect(() => {
      db.query("SELECT wait_state FROM session_state").all()
    }).not.toThrow()
  })

  test("trigger propagate_priority_to_cwd still exists after migration", () => {
    const db = oldSchemaDb()
    runMigrations(db)
    const triggerRow = db
      .query(
        "SELECT name FROM sqlite_master WHERE type='trigger' AND name='propagate_priority_to_cwd'",
      )
      .get() as { name: string } | null
    expect(triggerRow?.name).toBe("propagate_priority_to_cwd")
  })

  test("adds profile column to old schema (no profile col before migration)", () => {
    const db = oldSchemaDb()
    // Confirm the old schema has no profile column
    const colsBefore = db.query("PRAGMA table_info(session_status)").all() as Array<{ name: string }>
    expect(colsBefore.map((c) => c.name)).not.toContain("profile")

    runMigrations(db)

    const colsAfter = db.query("PRAGMA table_info(session_status)").all() as Array<{ name: string }>
    expect(colsAfter.map((c) => c.name)).toContain("profile")
  })

  test("profile migration is idempotent (2nd runMigrations doesn't throw)", () => {
    const db = oldSchemaDb()
    runMigrations(db)
    expect(() => runMigrations(db)).not.toThrow()
    const cols = db.query("PRAGMA table_info(session_status)").all() as Array<{ name: string }>
    expect(cols.map((c) => c.name)).toContain("profile")
  })

  test("_debug_log table still exists after migration", () => {
    const db = oldSchemaDb()
    runMigrations(db)
    const tableRow = db
      .query("SELECT name FROM sqlite_master WHERE type='table' AND name='_debug_log'")
      .get() as { name: string } | null
    expect(tableRow?.name).toBe("_debug_log")
  })
})
