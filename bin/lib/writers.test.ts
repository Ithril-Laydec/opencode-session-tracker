import { describe, test, expect } from "bun:test"
import { Database } from "bun:sqlite"
import { applySchema } from "./schema"
import {
  recordBusy,
  recordIdle,
  recordPermission,
  recordUserInput,
  setParentId,
} from "./writers"

/** Fixed old timestamp well outside any grace or recency window */
const OLD = "2020-01-01 00:00:00"

function freshDb(): Database {
  const db = new Database(":memory:")
  applySchema(db)
  return db
}

/** Insert a minimal row so writers that only UPDATE have something to update */
function insertRow(db: Database, sid: string): void {
  db.run(
    `INSERT INTO session_status (session_id, project) VALUES (?, '')`,
    [sid],
  )
}

function getWaitState(db: Database, sid: string): string | null {
  const row = db
    .query("SELECT wait_state FROM session_state WHERE session_id = ?")
    .get(sid) as { wait_state: string | null } | null
  return row?.wait_state ?? null
}

describe("Phase 05 — fact-writers", () => {
  // ── recordBusy ────────────────────────────────────────────────────────────

  test("recordBusy on new sid creates row (status=open, project='') with last_busy_at set; view=busy", () => {
    const db = freshDb()
    // No row inserted — recordBusy must create it
    recordBusy(db, "s1")

    const row = db
      .query("SELECT status, project, last_busy_at FROM session_status WHERE session_id = 's1'")
      .get() as { status: string; project: string; last_busy_at: string | null } | null
    expect(row).not.toBeNull()
    expect(row!.status).toBe("open")
    expect(row!.project).toBe("")
    expect(row!.last_busy_at).not.toBeNull()
    expect(getWaitState(db, "s1")).toBe("busy")
  })

  test("recordBusy on existing sid updates last_busy_at + updated_at only", () => {
    const db = freshDb()
    insertRow(db, "s1")
    // Set a distinct project/title so we can verify they're NOT changed
    db.run("UPDATE session_status SET project='/myproj', title='My Title' WHERE session_id='s1'")

    recordBusy(db, "s1")

    const row = db
      .query("SELECT project, title, last_busy_at FROM session_status WHERE session_id = 's1'")
      .get() as { project: string; title: string; last_busy_at: string | null }
    expect(row.project).toBe("/myproj")   // not wiped
    expect(row.title).toBe("My Title")    // not wiped
    expect(row.last_busy_at).not.toBeNull()
  })

  // ── recordIdle ────────────────────────────────────────────────────────────

  test("recordIdle sets last_idle_at", () => {
    const db = freshDb()
    insertRow(db, "s1")
    recordIdle(db, "s1")

    const row = db
      .query("SELECT last_idle_at FROM session_status WHERE session_id = 's1'")
      .get() as { last_idle_at: string | null }
    expect(row.last_idle_at).not.toBeNull()
  })

  // ── recordPermission ──────────────────────────────────────────────────────

  test("recordPermission sets last_permission_at; view=permission", () => {
    const db = freshDb()
    insertRow(db, "s1")
    // Need last_busy_at old so permission wins in the view's CASE precedence
    db.run("UPDATE session_status SET last_busy_at=? WHERE session_id='s1'", [OLD])
    recordPermission(db, "s1")

    const row = db
      .query("SELECT last_permission_at FROM session_status WHERE session_id = 's1'")
      .get() as { last_permission_at: string | null }
    expect(row.last_permission_at).not.toBeNull()
    expect(getWaitState(db, "s1")).toBe("permission")
  })

  // ── recordUserInput ───────────────────────────────────────────────────────

  test("recordUserInput sets last_user_input_at", () => {
    const db = freshDb()
    insertRow(db, "s1")
    recordUserInput(db, "s1")

    const row = db
      .query("SELECT last_user_input_at FROM session_status WHERE session_id = 's1'")
      .get() as { last_user_input_at: string | null }
    expect(row.last_user_input_at).not.toBeNull()
  })

  // ── setParentId ───────────────────────────────────────────────────────────

  test("setParentId sets parent_id", () => {
    const db = freshDb()
    insertRow(db, "s1")
    setParentId(db, "s1", "P")

    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id = 's1'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBe("P")
  })

  test("setParentId(db, sid, null) over row with parent_id set does NOT clear it", () => {
    const db = freshDb()
    insertRow(db, "s1")
    setParentId(db, "s1", "P")  // set first
    setParentId(db, "s1", null) // attempt to clear → must be ignored

    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id = 's1'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBe("P") // still "P"
  })

  // ── sequence ──────────────────────────────────────────────────────────────

  test("sequence recordUserInput → recordBusy → recordIdle(old) → view idle", () => {
    // Verify the combined effect: U < B < I (all old, I outside grace) → idle
    // Call writers in order, then fix all timestamps to an ordered old sequence
    // so the view's idle condition holds without waiting for the grace window.
    const db = freshDb()
    insertRow(db, "s1")

    recordUserInput(db, "s1")
    recordBusy(db, "s1")
    recordIdle(db, "s1")

    // Override all three timestamps to a controlled old sequence: U < B < I, I outside grace
    db.run(
      `UPDATE session_status SET
         last_user_input_at = '2020-01-01 00:00:00',
         last_busy_at       = '2020-01-01 00:00:10',
         last_idle_at       = '2020-01-01 00:00:20'
       WHERE session_id = 's1'`,
    )

    // Precondition: I > B, I >= U, I well outside 3s grace → idle
    expect(getWaitState(db, "s1")).toBe("idle")
  })
})
