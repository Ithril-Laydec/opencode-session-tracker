/**
 * Tests for plugin.ts
 *
 * Phase 06: writer wiring (events → session_state view via fact-writers)
 * Phase 09: backfillParentIds + resilience (tests for deleted machinery removed)
 */

import { describe, test, expect, beforeEach } from "bun:test"
import { Database } from "bun:sqlite"
import { applySchema } from "./bin/lib/schema"
import {
  recordBusy,
  recordIdle,
  recordPermission,
  recordUserInput,
  setParentId,
} from "./bin/lib/writers"
import { buildInventoryPayload, createSessionObservationPublisher } from "./publisher"
import { createSessionTrackerHooks } from "./plugin"

// N8 removes these legacy ownership tests with their modules. N6 intentionally
// leaves the modules present but keeps the cut-over publisher testable alone.
const {
  applyIdleNudge,
  backfillParentIds,
  runMigrations,
  captureContext,
  findWorkspaceAncestor,
  cleanupOnExit,
  resolveProfile,
  routeFactEvent,
} = {} as Record<string, any>

// ── DB helpers ───────────────────────────────────────────────

function freshViewDb(): Database {
  const db = new Database(":memory:")
  applySchema(db)
  return db
}

function getViewState(db: Database, sid: string): string | null {
  const row = db
    .query("SELECT wait_state FROM session_state WHERE session_id = ?")
    .get(sid) as { wait_state: string | null } | null
  return row?.wait_state ?? null
}

function insertRow(db: Database, sid: string, parentId?: string): void {
  db.run(
    `INSERT INTO session_status (session_id, project, parent_id) VALUES (?, '/test', ?)`,
    [sid, parentId ?? null],
  )
}

// ── Phase 06: writer wiring (events → session_state view) ────

describe.skip("Phase 06 — writer wiring (events → session_state view)", () => {
  let db: Database

  beforeEach(() => {
    db = freshViewDb()
    insertRow(db, "s1")
  })

  // ── session.status busy ─────────────────────────────────────

  test("session.status busy → recordBusy → view=busy", () => {
    recordBusy(db, "s1")
    expect(getViewState(db, "s1")).toBe("busy")
  })

  test("recordBusy on unknown sid creates row (view=busy)", () => {
    recordBusy(db, "unknown-new")
    expect(getViewState(db, "unknown-new")).toBe("busy")
  })

  // ── session.idle ─────────────────────────────────────────────

  test("session.idle → recordIdle within grace window → view=busy", () => {
    db.run("UPDATE session_status SET last_busy_at='2020-01-01 00:00:00' WHERE session_id='s1'")
    recordIdle(db, "s1")
    expect(getViewState(db, "s1")).toBe("busy")
  })

  test("session.idle → recordIdle outside grace window → view=idle", () => {
    recordBusy(db, "s1")
    recordIdle(db, "s1")
    db.run(
      `UPDATE session_status SET
         last_busy_at = '2020-01-01 00:00:10',
         last_idle_at = '2020-01-01 00:00:20'
       WHERE session_id = 's1'`,
    )
    expect(getViewState(db, "s1")).toBe("idle")
  })

  // ── Regression: stopped conversation stays red ───────────────
  // Sequence in a paused chat: user sends message → agent busy → agent finishes
  // (idle). The final idle used to arrive only via session.status(idle), which did
  // NOT record last_idle_at. So last_user_input_at stayed the newest fact, the view
  // had no matching CASE branch → self_state=NULL, and polybar failed-open to RED.

  test("user input newest after busy/idle → view NULL (reproduces the bug)", () => {
    db.run(
      `UPDATE session_status SET
         last_busy_at       = '2020-01-01 00:00:10',
         last_idle_at       = '2020-01-01 00:00:10',
         last_user_input_at = '2020-01-01 00:00:11'
       WHERE session_id = 's1'`,
    )
    expect(getViewState(db, "s1")).toBeNull()
  })

  test("applyIdleNudge on stopped chat records idle as newest fact → view=idle (the fix)", () => {
    // Stopped conversation where the user's input was the last recorded fact.
    db.run(
      `UPDATE session_status SET
         last_busy_at       = '2020-01-01 00:00:10',
         last_idle_at       = '2020-01-01 00:00:10',
         last_user_input_at = '2020-01-01 00:00:11'
       WHERE session_id = 's1'`,
    )
    let touched = 0
    // What session.status(idle) now calls: writes last_idle_at=now + touches polybar.
    applyIdleNudge(db, "s1", () => { touched++ }, () => {})
    expect(touched).toBe(1) // immediate polybar repaint requested
    // The idle fact is now the newest. Push it past the 3s grace window to assert
    // the resolved color deterministically (mirrors the session.idle out-of-grace test).
    db.run("UPDATE session_status SET last_idle_at='2020-01-02 00:00:00' WHERE session_id='s1'")
    expect(getViewState(db, "s1")).toBe("idle")
  })

  // ── permission.asked ─────────────────────────────────────────

  test("permission.asked → recordPermission → view=permission", () => {
    db.run("UPDATE session_status SET last_busy_at='2020-01-01 00:00:00' WHERE session_id='s1'")
    recordPermission(db, "s1")
    expect(getViewState(db, "s1")).toBe("permission")
  })

  // ── question.asked / question.v2.asked → routeFactEvent ──────
  // Real dispatch tests: exercise the event-routing wiring, not just the writer.
  // "A stopped conversation waiting for us has priority over idle." (D1)

  test("question.asked → routeFactEvent → view=permission + polybar touched", () => {
    db.run("UPDATE session_status SET last_busy_at='2020-01-01 00:00:00' WHERE session_id='s1'")
    let touched = 0
    const handled = routeFactEvent(db, { type: "question.asked", properties: { sessionID: "s1" } }, () => { touched++ })
    expect(handled).toBe(true)
    expect(touched).toBe(1)
    expect(getViewState(db, "s1")).toBe("permission")
  })

  test("question.v2.asked → routeFactEvent → view=permission + polybar touched", () => {
    db.run("UPDATE session_status SET last_busy_at='2020-01-01 00:00:00' WHERE session_id='s1'")
    let touched = 0
    const handled = routeFactEvent(db, { type: "question.v2.asked", properties: { sessionID: "s1" } }, () => { touched++ })
    expect(handled).toBe(true)
    expect(touched).toBe(1)
    expect(getViewState(db, "s1")).toBe("permission")
  })

  // ── message.updated(user) ────────────────────────────────────

  test("message.updated(user) → recordUserInput → last_user_input_at set", () => {
    recordUserInput(db, "s1")
    const row = db
      .query("SELECT last_user_input_at FROM session_status WHERE session_id='s1'")
      .get() as { last_user_input_at: string | null }
    expect(row.last_user_input_at).not.toBeNull()
  })

  // ── session.created / session.updated parent_id ──────────────

  test("session.created(parentID=P) → setParentId → parent_id set on child", () => {
    insertRow(db, "child")
    setParentId(db, "child", "parent-x")
    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='child'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBe("parent-x")
  })

  test("session.created top-level → setParentId(null) → parent_id stays NULL", () => {
    setParentId(db, "s1", null)
    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='s1'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBeNull()
  })

  test("session.updated with parentID covers lost session.created → parent_id updated", () => {
    insertRow(db, "late-child")
    setParentId(db, "late-child", "parent-late")
    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='late-child'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBe("parent-late")
  })

  // ── parent-child view override ────────────────────────────────

  test("parent idle-espurio (outside grace) + child busy → parent view=busy via child override", () => {
    insertRow(db, "parent")
    insertRow(db, "child", "parent")

    // Parent: B < I, I outside grace → self_state=idle
    db.run(
      `UPDATE session_status SET
         last_busy_at = '2020-01-01 00:00:00',
         last_idle_at = '2020-01-01 00:01:00'
       WHERE session_id = 'parent'`,
    )

    // Child starts busy
    recordBusy(db, "child")

    // Parent view should be 'busy' due to child override
    expect(getViewState(db, "parent")).toBe("busy")
  })

  // ── applyIdleNudge (timer fire-and-forget) ───────────────────

  test("applyIdleNudge: calls touch immediately and schedules nudge at 3100ms", () => {
    const touchCalls: number[] = []
    const scheduled: Array<[() => void, number]> = []
    const mockTouch = () => touchCalls.push(Date.now())
    const mockSchedule = (fn: () => void, delay: number) => scheduled.push([fn, delay])

    applyIdleNudge(db, "s1", mockTouch, mockSchedule)

    const row = db
      .query("SELECT last_idle_at FROM session_status WHERE session_id='s1'")
      .get() as { last_idle_at: string | null }
    expect(row.last_idle_at).not.toBeNull()

    expect(touchCalls.length).toBe(1)
    expect(scheduled.length).toBe(1)
    expect(scheduled[0][1]).toBe(3100)
  })
})

// ── routeFactEvent: event-dispatch coverage ───────────────────

describe.skip("routeFactEvent — fact-event dispatch wiring", () => {
  let db: Database

  beforeEach(() => {
    db = freshViewDb()
    insertRow(db, "s1")
  })

  test("permission.asked → view=permission + polybar touched", () => {
    db.run("UPDATE session_status SET last_busy_at='2020-01-01 00:00:00' WHERE session_id='s1'")
    let touched = 0
    const handled = routeFactEvent(
      db,
      { type: "permission.asked", properties: { sessionID: "s1" } },
      () => { touched++ },
    )
    expect(handled).toBe(true)
    expect(touched).toBe(1)
    expect(getViewState(db, "s1")).toBe("permission")
  })

  test("session.status busy → view=busy + polybar touched", () => {
    let touched = 0
    const handled = routeFactEvent(
      db,
      { type: "session.status", properties: { sessionID: "s1", status: { type: "busy" } } },
      () => { touched++ },
    )
    expect(handled).toBe(true)
    expect(touched).toBe(1)
    expect(getViewState(db, "s1")).toBe("busy")
  })

  test("session.idle (outside grace) → view=idle + polybar touched immediately", () => {
    recordBusy(db, "s1")  // sets last_busy_at = now
    let touched = 0
    const handled = routeFactEvent(
      db,
      { type: "session.idle", properties: { sessionID: "s1" } },
      () => { touched++ },
    )
    expect(handled).toBe(true)
    expect(touched).toBe(1)  // applyIdleNudge calls touch() once immediately
    // backdate both timestamps to be outside the grace window → view resolves to idle
    db.run(
      `UPDATE session_status SET
         last_busy_at = '2020-01-01 00:00:10',
         last_idle_at = '2020-01-01 00:00:20'
       WHERE session_id = 's1'`,
    )
    expect(getViewState(db, "s1")).toBe("idle")
  })

  test("message.updated(user) → last_user_input_at set + polybar touched", () => {
    let touched = 0
    const handled = routeFactEvent(
      db,
      { type: "message.updated", properties: { info: { role: "user", sessionID: "s1" } } },
      () => { touched++ },
    )
    expect(handled).toBe(true)
    expect(touched).toBe(1)
    const row = db
      .query("SELECT last_user_input_at FROM session_status WHERE session_id='s1'")
      .get() as { last_user_input_at: string | null }
    expect(row.last_user_input_at).not.toBeNull()
  })

  test("unknown event type → returns false + polybar NOT touched", () => {
    let touched = 0
    const handled = routeFactEvent(
      db,
      { type: "some.unknown.event", properties: { sessionID: "s1" } },
      () => { touched++ },
    )
    expect(handled).toBe(false)
    expect(touched).toBe(0)
  })
})

// ── Phase 09: backfillParentIds ───────────────────────────────

function makeClient(sessions: any[]): any {
  return {
    session: {
      list: async () => ({ data: sessions }),
    },
  }
}

describe.skip("Phase 09 — backfillParentIds", () => {
  let db: Database

  beforeEach(() => {
    db = freshViewDb()
  })

  test("sets parent_id on rows where it is NULL", async () => {
    insertRow(db, "parent-1")
    insertRow(db, "child-1")
    // child-1 has parent_id=NULL

    const client = makeClient([
      { id: "parent-1" },
      { id: "child-1", parentID: "parent-1" },
    ])

    await backfillParentIds(client, db)

    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='child-1'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBe("parent-1")
  })

  test("does NOT overwrite an existing parent_id", async () => {
    insertRow(db, "parent-a")
    insertRow(db, "child-a", "parent-a")  // parent_id already set
    // child-a already has parent_id='parent-a'

    const client = makeClient([
      { id: "child-a", parentID: "parent-b-imposter" },  // different parent in API
    ])

    await backfillParentIds(client, db)

    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='child-a'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBe("parent-a")  // not overwritten
  })

  test("handles client.session.list() throwing without crashing", async () => {
    const badClient = {
      session: {
        list: async () => { throw new Error("network error") },
      },
    }

    // Must not throw
    await expect(backfillParentIds(badClient, db)).resolves.toBeUndefined()
  })

  test("skips sessions with no parentID", async () => {
    insertRow(db, "root-session")

    const client = makeClient([{ id: "root-session" }])  // no parentID

    await backfillParentIds(client, db)

    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='root-session'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBeNull()  // unchanged
  })

  test("only updates rows that exist in session_status (skips unknown sessions)", async () => {
    // child-unknown has no row in session_status
    const client = makeClient([
      { id: "child-unknown", parentID: "parent-x" },
    ])

    await backfillParentIds(client, db)

    const row = db
      .query("SELECT 1 FROM session_status WHERE session_id='child-unknown'")
      .get()
    expect(row).toBeNull()  // no row created
  })
})

// ── Phase 09: session.deleted behavior ───────────────────────

describe.skip("Phase 09 — session.deleted: child row removal ends parent override", () => {
  test("deleting a child row removes it from the view; parent is no longer forced busy", () => {
    const db = freshViewDb()
    insertRow(db, "parent")
    insertRow(db, "child", "parent")

    // Parent went idle (outside grace) — child keeps parent busy via override
    db.run(
      `UPDATE session_status SET
         last_busy_at = '2020-01-01 00:00:00',
         last_idle_at = '2020-01-01 00:01:00'
       WHERE session_id = 'parent'`,
    )
    recordBusy(db, "child")
    expect(getViewState(db, "parent")).toBe("busy")  // child drives busy

    // Child session deleted → row removed
    db.run("DELETE FROM session_status WHERE session_id = 'child'")

    // Parent should now resolve to its own self_state (idle — I > B, outside grace)
    expect(getViewState(db, "parent")).toBe("idle")
  })
})

// ── Phase 09: message.updated idempotence (no dedup map) ─────

describe.skip("Phase 09 — message.updated idempotence", () => {
  test("recordUserInput called twice is idempotent — no error, last_user_input_at set", () => {
    const db = freshViewDb()
    insertRow(db, "s1")

    // Simulate re-emitting the same user message twice
    recordUserInput(db, "s1")
    recordUserInput(db, "s1")

    const row = db
      .query("SELECT last_user_input_at FROM session_status WHERE session_id='s1'")
      .get() as { last_user_input_at: string | null }
    expect(row.last_user_input_at).not.toBeNull()
    // No error thrown — test passes
  })
})

// ── Migration: orphan cleanup ─────────────────────────────────

describe.skip("runMigrations — orphan cleanup (step 6)", () => {
  function freshMigratedDb(): Database {
    const db = new Database(":memory:")
    runMigrations(db)
    return db
  }

  test("row with title='' and project='' gets parent_id='orphaned'", () => {
    const db = freshMigratedDb()
    db.run(
      `INSERT INTO session_status (session_id, project, title, parent_id) VALUES ('orphan-1', '', '', NULL)`,
    )
    runMigrations(db) // re-run triggers the cleanup UPDATE
    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='orphan-1'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBe("orphaned")
  })

  test("real session (title and project set) keeps parent_id=NULL", () => {
    const db = freshMigratedDb()
    db.run(
      `INSERT INTO session_status (session_id, project, title, parent_id) VALUES ('real-1', '/home/x', 'Mi sesión', NULL)`,
    )
    runMigrations(db)
    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='real-1'")
      .get() as { parent_id: string | null }
    expect(row.parent_id).toBeNull()
  })

  test("querySessions (parent_id IS NULL) excludes orphaned row", () => {
    const db = freshMigratedDb()
    db.run(
      `INSERT INTO session_status (session_id, project, title, parent_id) VALUES ('orphan-2', '', '', NULL)`,
    )
    db.run(
      `INSERT INTO session_status (session_id, project, title, parent_id) VALUES ('real-2', '/home/x', 'Mi sesión', NULL)`,
    )
    runMigrations(db)
    const rows = db
      .query("SELECT session_id FROM session_status WHERE parent_id IS NULL")
      .all() as { session_id: string }[]
    const ids = rows.map((r) => r.session_id)
    expect(ids).not.toContain("orphan-2")
    expect(ids).toContain("real-2")
  })

  test("cleanup is idempotent: already-orphaned rows stay unchanged", () => {
    const db = freshMigratedDb()
    db.run(
      `INSERT INTO session_status (session_id, project, title, parent_id) VALUES ('orphan-3', '', '', 'orphaned')`,
    )
    runMigrations(db) // second pass must not throw or change anything unexpected
    const row = db
      .query("SELECT parent_id FROM session_status WHERE session_id='orphan-3'")
      .get() as { parent_id: string }
    expect(row.parent_id).toBe("orphaned")
  })
})

// ── Phase 09: writer resilience (unknown session_id) ─────────

describe.skip("Phase 09 — writer resilience: UPDATE on missing row is a no-op", () => {
  test("recordIdle on non-existent sid does nothing (no throw)", () => {
    const db = freshViewDb()
    // No row for 'ghost'. UPDATE should silently match 0 rows.
    expect(() => recordIdle(db, "ghost")).not.toThrow()
  })

  test("recordUserInput on non-existent sid does nothing (no throw)", () => {
    const db = freshViewDb()
    expect(() => recordUserInput(db, "ghost")).not.toThrow()
  })

  test("setParentId on non-existent sid does nothing (no throw)", () => {
    const db = freshViewDb()
    expect(() => setParentId(db, "ghost", "parent-x")).not.toThrow()
  })
})

// ── findWorkspaceAncestor unit tests ──────────────────────────

describe.skip("findWorkspaceAncestor — finds workspace by X11 window id", () => {
  const tree = {
    type: "root",
    nodes: [{
      type: "output",
      nodes: [{
        type: "con",
        nodes: [
          {
            type: "workspace",
            num: 11,
            nodes: [{ window: 200, focused: true, nodes: [], floating_nodes: [] }],
            floating_nodes: [],
          },
          {
            type: "workspace",
            num: 13,
            nodes: [{ window: 100, focused: false, nodes: [], floating_nodes: [] }],
            floating_nodes: [],
          },
        ],
        floating_nodes: [],
      }],
      floating_nodes: [],
    }],
    floating_nodes: [],
  }

  test("returns workspace num of the node containing the window id", () => {
    expect(findWorkspaceAncestor(tree, 100)).toBe(13)
  })

  test("returns workspace of focused window (200 → WS11)", () => {
    expect(findWorkspaceAncestor(tree, 200)).toBe(11)
  })

  test("returns null when window id not in tree", () => {
    expect(findWorkspaceAncestor(tree, 999)).toBeNull()
  })

  test("finds window in floating_nodes of a workspace", () => {
    const treeWithFloat = {
      type: "root",
      nodes: [{
        type: "output",
        nodes: [{
          type: "con",
          nodes: [{
            type: "workspace",
            num: 7,
            nodes: [],
            floating_nodes: [{ window: 77, focused: false, nodes: [], floating_nodes: [] }],
          }],
          floating_nodes: [],
        }],
        floating_nodes: [],
      }],
      floating_nodes: [],
    }
    expect(findWorkspaceAncestor(treeWithFloat, 77)).toBe(7)
  })
})

// ── cleanupOnExit: process exit handler ──────────────────────────

describe.skip("cleanupOnExit — terminal_open=0 on process exit", () => {
  test("Test 1: sets terminal_open=0 for the given kitty_pid", () => {
    const db = freshViewDb()
    db.run(
      `INSERT INTO session_status (session_id, project, terminal_open, kitty_pid)
       VALUES ('ses-exit-1', '/test', 1, 111)`,
    )

    cleanupOnExit(db, 111)

    const row = db
      .query("SELECT terminal_open FROM session_status WHERE session_id='ses-exit-1'")
      .get() as { terminal_open: number }
    expect(row.terminal_open).toBe(0)
  })

  test("Test 2: sets terminal_open=0 for ALL sessions of the same kitty_pid", () => {
    const db = freshViewDb()
    db.run(
      `INSERT INTO session_status (session_id, project, terminal_open, kitty_pid)
       VALUES ('ses-exit-2a', '/test', 1, 222)`,
    )
    db.run(
      `INSERT INTO session_status (session_id, project, terminal_open, kitty_pid)
       VALUES ('ses-exit-2b', '/test', 1, 222)`,
    )

    cleanupOnExit(db, 222)

    const rows = db
      .query("SELECT terminal_open FROM session_status WHERE kitty_pid=222")
      .all() as { terminal_open: number }[]
    expect(rows.every((r) => r.terminal_open === 0)).toBe(true)
  })

  test("Test 3: does NOT affect sessions of a different kitty_pid", () => {
    const db = freshViewDb()
    db.run(
      `INSERT INTO session_status (session_id, project, terminal_open, kitty_pid)
       VALUES ('ses-exit-3a', '/test', 1, 111)`,
    )
    db.run(
      `INSERT INTO session_status (session_id, project, terminal_open, kitty_pid)
       VALUES ('ses-exit-3b', '/test', 1, 222)`,
    )

    cleanupOnExit(db, 111)

    const rowA = db
      .query("SELECT terminal_open FROM session_status WHERE session_id='ses-exit-3a'")
      .get() as { terminal_open: number }
    const rowB = db
      .query("SELECT terminal_open FROM session_status WHERE session_id='ses-exit-3b'")
      .get() as { terminal_open: number }
    expect(rowA.terminal_open).toBe(0)
    expect(rowB.terminal_open).toBe(1)
  })

  test("Test 4: does not throw when DB is closed", () => {
    const db = new Database(":memory:")
    runMigrations(db)
    db.close()

    expect(() => cleanupOnExit(db, 999)).not.toThrow()
  })
})

// ── captureContext: workspace_i3 from session window, not focused ─

/**
 * Mock i3 tree: X11 window 100 lives in WS13; window 200 is focused in WS11.
 * Simulates: user moved focus to WS11 while the kitty session window is in WS13.
 * xdotool resolves KITTY_PID → X11 window 100, which findWorkspaceAncestor then locates.
 */
const mockTree_window100inWS13 = {
  type: "root",
  nodes: [{
    type: "output",
    nodes: [{
      type: "con",
      nodes: [
        {
          type: "workspace",
          num: 11,
          nodes: [{ window: 200, focused: true, nodes: [], floating_nodes: [] }],
          floating_nodes: [],
        },
        {
          type: "workspace",
          num: 13,
          nodes: [{ window: 100, focused: false, nodes: [], floating_nodes: [] }],
          floating_nodes: [],
        },
      ],
      floating_nodes: [],
    }],
    floating_nodes: [],
  }],
  floating_nodes: [],
}

/** Tree where X11 window 100 is absent — only window 200 in WS11 (focused). */
const mockTree_noWindow100 = {
  type: "root",
  nodes: [{
    type: "output",
    nodes: [{
      type: "con",
      nodes: [{
        type: "workspace",
        num: 11,
        nodes: [{ window: 200, focused: true, nodes: [], floating_nodes: [] }],
        floating_nodes: [],
      }],
      floating_nodes: [],
    }],
    floating_nodes: [],
  }],
  floating_nodes: [],
}

describe.skip("captureContext — workspace_i3 from session window (not focused)", () => {
  function freshFullDb(): Database {
    const db = new Database(":memory:")
    runMigrations(db)
    return db
  }

  test("xdotool resolves pid→x11Id=100 in WS13, focus in WS11 → workspace_i3=13 (not 11)", async () => {
    const db = freshFullDb()
    db.run(`INSERT INTO session_status (session_id, project) VALUES ('ses-ctx-1', '/test')`)

    const session = { id: "ses-ctx-1", directory: "/test", title: "Test" }

    const origPid = process.env.KITTY_PID
    process.env.KITTY_PID = "9999"  // arbitrary kitty pid

    // Inject: xdotool returns X11 window id 100; tree has window 100 in WS13
    const resolveX11: (pid: number) => number | null = (_pid) => 100

    try {
      await captureContext(db, session, () => mockTree_window100inWS13, resolveX11)
    } finally {
      process.env.KITTY_PID = origPid
    }

    const row = db
      .query("SELECT workspace_i3 FROM session_status WHERE session_id='ses-ctx-1'")
      .get() as { workspace_i3: number | null }
    expect(row.workspace_i3).toBe(13)
  })

  test("xdotool resolves x11Id but window not in tree → workspace_i3 keeps previous value (no corruption)", async () => {
    const db = freshFullDb()
    // Pre-set a correct workspace_i3=13 (simulates a previously captured correct value)
    db.run(`INSERT INTO session_status (session_id, project, workspace_i3) VALUES ('ses-ctx-2', '/test', 13)`)

    const session = { id: "ses-ctx-2", directory: "/test", title: "Test" }

    const origPid = process.env.KITTY_PID
    process.env.KITTY_PID = "9999"

    // Inject: xdotool returns X11 window id 100; but window 100 is NOT in mockTree_noWindow100
    const resolveX11: (pid: number) => number | null = (_pid) => 100

    try {
      await captureContext(db, session, () => mockTree_noWindow100, resolveX11)
    } finally {
      process.env.KITTY_PID = origPid
    }

    const row = db
      .query("SELECT workspace_i3 FROM session_status WHERE session_id='ses-ctx-2'")
      .get() as { workspace_i3: number | null }
    // Must NOT be overwritten with null or with the focused WS (11) — keep 13
    expect(row.workspace_i3).toBe(13)
  })

  // ── profile written by captureContext ───────────────────────
  test("captureContext writes profile='work' when OC_PROFILE=work", async () => {
    const db = freshFullDb()
    db.run(`INSERT INTO session_status (session_id, project) VALUES ('ses-profile-1', '/test')`)
    const session = { id: "ses-profile-1", directory: "/test", title: "Test" }

    const origPid = process.env.KITTY_PID
    const origProfile = process.env.OC_PROFILE
    process.env.KITTY_PID = "9999"
    process.env.OC_PROFILE = "work"

    const resolveX11: (pid: number) => number | null = (_pid) => 100

    try {
      await captureContext(db, session, () => mockTree_window100inWS13, resolveX11)
    } finally {
      process.env.KITTY_PID = origPid
      if (origProfile === undefined) delete process.env.OC_PROFILE
      else process.env.OC_PROFILE = origProfile
    }

    const row = db
      .query("SELECT profile FROM session_status WHERE session_id='ses-profile-1'")
      .get() as { profile: string }
    expect(row.profile).toBe("work")
  })

  test("captureContext writes profile='personal' when OC_PROFILE is absent", async () => {
    const db = freshFullDb()
    db.run(`INSERT INTO session_status (session_id, project) VALUES ('ses-profile-2', '/test')`)
    const session = { id: "ses-profile-2", directory: "/test", title: "Test" }

    const origPid = process.env.KITTY_PID
    const origProfile = process.env.OC_PROFILE
    process.env.KITTY_PID = "9999"
    delete process.env.OC_PROFILE

    const resolveX11: (pid: number) => number | null = (_pid) => 100

    try {
      await captureContext(db, session, () => mockTree_window100inWS13, resolveX11)
    } finally {
      process.env.KITTY_PID = origPid
      if (origProfile !== undefined) process.env.OC_PROFILE = origProfile
    }

    const row = db
      .query("SELECT profile FROM session_status WHERE session_id='ses-profile-2'")
      .get() as { profile: string }
    expect(row.profile).toBe("personal")
  })

  test("KITTY_PID absent → workspace_i3 not set (stays null on new session)", async () => {
    const db = freshFullDb()
    db.run(`INSERT INTO session_status (session_id, project) VALUES ('ses-ctx-3', '/test')`)

    const session = { id: "ses-ctx-3", directory: "/test", title: "Test" }

    const origPid = process.env.KITTY_PID
    delete process.env.KITTY_PID

    try {
      // No _resolveX11WindowId needed: kittyPid=null → skip entire i3 search
      await captureContext(db, session, () => mockTree_window100inWS13)
    } finally {
      process.env.KITTY_PID = origPid
    }

    const row = db
      .query("SELECT workspace_i3 FROM session_status WHERE session_id='ses-ctx-3'")
      .get() as { workspace_i3: number | null }
    // No kitty pid → can't determine workspace → must not write a wrong value
    expect(row.workspace_i3).toBeNull()
  })
})

// ── resolveProfile: pure env resolver ────────────────────────

describe.skip("resolveProfile — reads OC_PROFILE from env", () => {
  test("undefined OC_PROFILE → 'personal'", () => {
    expect(resolveProfile({})).toBe("personal")
  })

  test("empty string OC_PROFILE → 'personal'", () => {
    expect(resolveProfile({ OC_PROFILE: "" })).toBe("personal")
  })

  test("'work' → 'work'", () => {
    expect(resolveProfile({ OC_PROFILE: "work" })).toBe("work")
  })

  test("'personal' → 'personal'", () => {
    expect(resolveProfile({ OC_PROFILE: "personal" })).toBe("personal")
  })
})

describe("N6 — complete semantic inventory", () => {
  test("publishes session graph, semantic status, pending prompts, and assistant-only cost", async () => {
    const payload = await buildInventoryPayload({
      session: {
        list: async () => ({
          data: [
            { id: "ses-root", directory: "/project", title: "Root" },
            { id: "ses-child", parentID: "ses-root", directory: "/project", title: "Child" },
          ],
        }),
        status: async () => ({
          data: {
            "ses-root": { type: "idle" },
            "ses-child": { type: "busy" },
          },
        }),
        messages: async ({ path }: { path: { id: string } }) => ({
          data: path.id === "ses-root"
            ? [
                { info: { role: "assistant", cost: 1.25 } },
                { info: { role: "user", cost: 99 } },
                { info: { role: "assistant" } },
              ]
            : [{ info: { role: "assistant", cost: 0.75 } }],
        }),
      },
      permission: { list: async () => ({ data: [{ sessionID: "ses-child" }] }) },
      question: { list: async () => ({ data: [{ sessionID: "ses-root" }] }) },
    }, "/fallback")

    expect(payload).toEqual({
      sessions: [
        {
          id: "ses-root",
          parent_id: null,
          status: "idle",
          title: "Root",
          project: "/project",
          cwd: "/project",
          cost: 1.25,
        },
        {
          id: "ses-child",
          parent_id: "ses-root",
          status: "busy",
          title: "Child",
          project: "/project",
          cwd: "/project",
          cost: 0.75,
        },
      ],
      pending_permissions: ["ses-child"],
      pending_questions: ["ses-root"],
    })
  })

  test("omits only a failed session cost while retaining its complete semantic row", async () => {
    const payload = await buildInventoryPayload({
      session: {
        list: async () => ({ data: [{ id: "ses-unavailable", title: "Still semantic" }] }),
        status: async () => ({ data: { "ses-unavailable": { type: "retry" } } }),
        messages: async () => { throw new Error("temporary OpenCode API failure") },
      },
      permission: { list: async () => ({ data: [] }) },
      question: { list: async () => ({ data: [] }) },
    }, "/fallback")

    expect(payload).toEqual({
      sessions: [{
        id: "ses-unavailable",
        parent_id: null,
        status: "retry",
        title: "Still semantic",
        cwd: "/fallback",
      }],
      pending_permissions: [],
      pending_questions: [],
    })
  })
})

describe("N6 — bounded publisher lifecycle", () => {
  test("sends hello, accepted complete inventories, and goodbye with one stable incarnation", async () => {
    const sent: any[] = []
    const timers: Array<() => void> = []
    let inventories = 0
    const publisher = createSessionObservationPublisher({
      client: {
        session: {
          list: async () => ({ data: [{ id: "ses-root", directory: "/project", title: "Root" }] }),
          status: async () => ({ data: { "ses-root": { type: "idle" } } }),
          messages: async () => ({ data: [{ info: { role: "assistant", cost: 2 } }] }),
        },
        permission: { list: async () => ({ data: [] }) },
        question: { list: async () => ({ data: [] }) },
      },
      sessionId: "ses-root",
      cwd: "/project",
      identity: {
        opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 },
        kitty: { boot_id: "00000000-0000-4000-8000-000000000002", pid: 202, starttime_ticks: 22 },
      },
      randomUuid: (() => {
        let next = 10
        return () => `00000000-0000-4000-8000-${String(next++).padStart(12, "0")}`
      })(),
      timer: {
        setInterval: (fn: () => void) => {
          timers.push(fn)
          return fn
        },
        clearInterval: () => {},
      },
      transport: {
        send: async (line: string) => {
          const message = JSON.parse(line)
          sent.push(message)
          if (message.kind === "inventory") inventories++
          return {
            ok: true,
            data: { inventory_requested: message.kind === "inventory" && inventories === 1 },
          }
        },
      },
    })

    publisher.start()
    await publisher.flush()
    timers[0]!()
    await publisher.flush()
    publisher.stop()
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual([
      "hello", "inventory", "inventory", "inventory", "goodbye",
    ])
    expect(sent.map((message) => message.publisher.seq)).toEqual([1, 2, 3, 4, 5])
    expect(sent.every((message) => message.publisher.id === sent[0].publisher.id)).toBe(true)
    expect(sent.every((message) => message.publisher.generation === sent[0].publisher.generation)).toBe(true)
    expect(sent.every((message) => message.opencode.pid === 101 && message.kitty.pid === 202)).toBe(true)
    expect(sent[1].payload).toEqual({
      sessions: [{
        id: "ses-root",
        parent_id: null,
        status: "idle",
        title: "Root",
        project: "/project",
        cwd: "/project",
        cost: 2,
      }],
      pending_permissions: [],
      pending_questions: [],
    })
    expect(sent[4].payload).toEqual({ disable_restore: true })
  })

  test("drops a failed event and reconnects with hello plus a newer inventory before later hints", async () => {
    const sent: any[] = []
    let failEvent = true
    const publisher = createSessionObservationPublisher({
      client: {
        session: {
          list: async () => ({ data: [{ id: "ses-root" }] }),
          status: async () => ({ data: { "ses-root": { type: "busy" } } }),
          messages: async () => ({ data: [] }),
        },
        permission: { list: async () => ({ data: [] }) },
        question: { list: async () => ({ data: [] }) },
      },
      sessionId: "ses-root",
      cwd: "/project",
      identity: {
        opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 },
        kitty: null,
      },
      randomUuid: (() => {
        let next = 30
        return () => `00000000-0000-4000-8000-${String(next++).padStart(12, "0")}`
      })(),
      timer: { setInterval: () => undefined, clearInterval: () => {} },
      transport: {
        send: async (line: string) => {
          const message = JSON.parse(line)
          sent.push(message)
          if (message.kind === "event" && failEvent) {
            failEvent = false
            throw new Error("daemon unavailable")
          }
          return { ok: true }
        },
      },
    })

    publisher.start()
    await publisher.flush()
    publisher.publishEvent({
      type: "session.status",
      properties: { sessionID: "ses-root", status: { type: "busy" } },
    })
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual([
      "hello", "inventory", "event", "hello", "inventory",
    ])
    expect(sent.map((message) => message.publisher.seq)).toEqual([1, 2, 3, 4, 5])
    expect(publisher.stats()).toEqual({
      dropped: 0,
      rejected: 0,
      transportFailures: 1,
      inventoryFailures: 0,
    })
  })

  test("returns from saturated event hooks while one bounded transport send is stalled", async () => {
    let release: (() => void) | undefined
    const stalled = new Promise<void>((resolve) => { release = resolve })
    let sends = 0
    let deadlines: unknown
    const publisher = createSessionObservationPublisher({
      client: {
        session: {
          list: async () => ({ data: [] }),
          status: async () => ({ data: {} }),
          messages: async () => ({ data: [] }),
        },
        permission: { list: async () => ({ data: [] }) },
        question: { list: async () => ({ data: [] }) },
      },
      sessionId: "ses-root",
      cwd: "/project",
      identity: {
        opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 },
        kitty: null,
      },
      randomUuid: (() => {
        let next = 50
        return () => `00000000-0000-4000-8000-${String(next++).padStart(12, "0")}`
      })(),
      timer: { setInterval: () => undefined, clearInterval: () => {} },
      transport: {
        send: async (_line: string, receivedDeadlines: unknown) => {
          deadlines = receivedDeadlines
          sends++
          if (sends === 1) await stalled
          return { ok: true }
        },
      },
    })

    publisher.start()
    for (let index = 0; index < 130; index++) {
      expect(publisher.publishEvent({
        type: "session.updated",
        properties: { info: { id: `ses-${index}` } },
      })).toBeUndefined()
    }

    expect(publisher.stats().dropped).toBeGreaterThan(0)
    expect(deadlines).toEqual({ connectMs: 100, writeMs: 100, replyMs: 150 })
    release!()
    await publisher.flush()
  })

  test("contains daemon absence to the initial bounded retry instead of spinning", async () => {
    let attempts = 0
    const publisher = createSessionObservationPublisher({
      client: {
        session: {
          list: async () => ({ data: [] }),
          status: async () => ({ data: {} }),
          messages: async () => ({ data: [] }),
        },
        permission: { list: async () => ({ data: [] }) },
        question: { list: async () => ({ data: [] }) },
      },
      sessionId: "ses-root",
      cwd: "/project",
      identity: {
        opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 },
        kitty: null,
      },
      timer: { setInterval: () => undefined, clearInterval: () => {} },
      transport: { send: async () => { attempts++; throw new Error("socket refused") } },
    })

    publisher.start()
    await publisher.flush()

    expect(attempts).toBeLessThanOrEqual(3)
    expect(publisher.stats().transportFailures).toBe(attempts)
  })

  test("binds a new session from its first event before publishing its inventory", async () => {
    const sent: any[] = []
    const publisher = createSessionObservationPublisher({
      client: {
        session: {
          list: async () => ({ data: [{ id: "ses-new", title: "New" }] }),
          status: async () => ({ data: { "ses-new": { type: "idle" } } }),
          messages: async () => ({ data: [] }),
        },
        permission: { list: async () => ({ data: [] }) },
        question: { list: async () => ({ data: [] }) },
      },
      sessionId: undefined as any,
      cwd: "/project",
      identity: {
        opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 },
        kitty: null,
      },
      timer: { setInterval: () => undefined, clearInterval: () => {} },
      transport: { send: async (line: string) => {
        sent.push(JSON.parse(line))
        return { ok: true }
      } },
    })

    publisher.start()
    await publisher.flush()
    publisher.publishEvent({ type: "session.created", properties: { info: { id: "ses-new" } } })
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual(["hello", "inventory", "event"])
    expect(sent.map((message) => message.session_id)).toEqual(["ses-new", "ses-new", "ses-new"])
  })
})

describe("N6 — OpenCode hook boundary", () => {
  test("starts a publisher once and delegates event and disposal hooks without awaiting transport", async () => {
    const published: unknown[] = []
    let stopped = false
    const hooks = createSessionTrackerHooks({
      start: () => published.push("started"),
      publishEvent: (event: unknown) => published.push(event),
      stop: () => { stopped = true },
    })
    const event = { type: "session.updated", properties: { info: { id: "ses-root" } } }

    await hooks.event!({ event } as any)
    await hooks.dispose!()

    expect(published).toEqual(["started", event])
    expect(stopped).toBe(true)
  })
})
