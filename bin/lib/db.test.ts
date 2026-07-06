import { describe, test, expect, beforeEach } from "bun:test"
import { Database } from "bun:sqlite"
import {
  querySessions,
  updateSessionStatus,
  findSessionsByIdPrefix,
  getSessionById,
  updateSessionDirectory,
} from "./db"
import type { Session } from "./types"

// ── Test helpers ────────────────────────────────────────────
function createTestDb(): Database {
  const db = new Database(":memory:")
  db.run(`
    CREATE TABLE session_status (
      session_id TEXT PRIMARY KEY,
      project    TEXT NOT NULL,
      title      TEXT DEFAULT '',
      status     TEXT DEFAULT 'open' CHECK(status IN ('open', 'closed', 'reopen', 'stash')),
      created_at TEXT DEFAULT (datetime('now')),
      updated_at TEXT DEFAULT (datetime('now')),
      parent_id  TEXT DEFAULT NULL
    )
  `)
  return db
}

function createFullTestDb(): Database {
  const db = new Database(":memory:")
  db.run(`
    CREATE TABLE session_status (
      session_id TEXT PRIMARY KEY,
      project    TEXT NOT NULL,
      title      TEXT DEFAULT '',
      status     TEXT DEFAULT 'open' CHECK(status IN ('open', 'closed', 'reopen', 'stash')),
      created_at TEXT DEFAULT (datetime('now')),
      updated_at TEXT DEFAULT (datetime('now')),
      cwd        TEXT,
      branch     TEXT,
      parent_id  TEXT DEFAULT NULL
    )
  `)
  return db
}

function insertFullSession(
  db: Database,
  session: Partial<Session> & { session_id: string },
): void {
  const defaults = {
    project: "/test/project",
    title: "Test session",
    status: "open",
    created_at: "2024-01-01T10:00:00",
    updated_at: "2024-01-01T10:00:00",
    cwd: "/test/project",
    branch: "main",
  }
  const s = { ...defaults, ...session } as any
  db.run(
    `INSERT INTO session_status (session_id, project, title, status, created_at, updated_at, cwd, branch)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
    [s.session_id, s.project, s.title, s.status, s.created_at, s.updated_at, s.cwd ?? null, s.branch ?? null],
  )
}

function insertSession(
  db: Database,
  session: Partial<Session> & { session_id: string },
): void {
  const defaults = {
    project: "/test/project",
    title: "Test session",
    status: "open",
    created_at: "2024-01-01T10:00:00",
    updated_at: "2024-01-01T10:00:00",
  }
  const s = { ...defaults, ...session }
  db.run(
    `INSERT INTO session_status (session_id, project, title, status, created_at, updated_at)
     VALUES (?, ?, ?, ?, ?, ?)`,
    [s.session_id, s.project, s.title, s.status, s.created_at, s.updated_at],
  )
}

function createTestDbWithParentId(): Database {
  const db = new Database(":memory:")
  db.run(`
    CREATE TABLE session_status (
      session_id TEXT PRIMARY KEY,
      project    TEXT NOT NULL,
      title      TEXT DEFAULT '',
      status     TEXT DEFAULT 'open' CHECK(status IN ('open', 'closed', 'reopen', 'stash')),
      created_at TEXT DEFAULT (datetime('now')),
      updated_at TEXT DEFAULT (datetime('now')),
      parent_id  TEXT DEFAULT NULL
    )
  `)
  return db
}

function insertSessionWithParent(
  db: Database,
  session: Partial<Session> & { session_id: string; parent_id?: string | null },
): void {
  const defaults = {
    project: "/test/project",
    title: "Test session",
    status: "open",
    created_at: "2024-01-01T10:00:00",
    updated_at: "2024-01-01T10:00:00",
  }
  const s = { ...defaults, ...session }
  db.run(
    `INSERT INTO session_status (session_id, project, title, status, created_at, updated_at, parent_id)
     VALUES (?, ?, ?, ?, ?, ?, ?)`,
    [s.session_id, s.project, s.title, s.status, s.created_at, s.updated_at, s.parent_id ?? null],
  )
}

// ── querySessions ───────────────────────────────────────────
describe("querySessions", () => {
  let db: Database

  beforeEach(() => {
    db = createTestDb()
  })

  test("returns all sessions when no filter", () => {
    insertSession(db, { session_id: "session-1" })
    insertSession(db, { session_id: "session-2" })

    const sessions = querySessions(db)
    expect(sessions).toHaveLength(2)
  })

  test("filters by project", () => {
    insertSession(db, { session_id: "session-1", project: "/project-a" })
    insertSession(db, { session_id: "session-2", project: "/project-b" })

    const sessions = querySessions(db, "/project-a")
    expect(sessions).toHaveLength(1)
    expect(sessions[0].session_id).toBe("session-1")
  })

  test("orders by status priority (open/reopen > stash > closed)", () => {
    insertSession(db, {
      session_id: "closed-1",
      status: "closed",
      updated_at: "2024-01-01T15:00:00",
    })
    insertSession(db, {
      session_id: "open-1",
      status: "open",
      updated_at: "2024-01-01T10:00:00",
    })
    insertSession(db, {
      session_id: "stash-1",
      status: "stash",
      updated_at: "2024-01-01T12:00:00",
    })

    const sessions = querySessions(db)
    expect(sessions[0].status).toBe("open")
    expect(sessions[1].status).toBe("stash")
    expect(sessions[2].status).toBe("closed")
  })

  test("within same status, orders by updated_at DESC", () => {
    insertSession(db, {
      session_id: "old",
      status: "open",
      updated_at: "2024-01-01T10:00:00",
    })
    insertSession(db, {
      session_id: "new",
      status: "open",
      updated_at: "2024-01-01T15:00:00",
    })

    const sessions = querySessions(db)
    expect(sessions[0].session_id).toBe("new")
    expect(sessions[1].session_id).toBe("old")
  })

  test("returns empty array when no sessions", () => {
    const sessions = querySessions(db)
    expect(sessions).toHaveLength(0)
  })
})

// ── querySessions — parent_id filtering ─────────────────────
describe("querySessions parent_id filtering", () => {
  let db: Database

  beforeEach(() => {
    db = createTestDbWithParentId()
  })

  test("excludes child sessions (parent_id IS NOT NULL) from results", () => {
    insertSessionWithParent(db, { session_id: "parent-1", parent_id: null })
    insertSessionWithParent(db, { session_id: "child-1", parent_id: "parent-1" })

    const sessions = querySessions(db)
    expect(sessions).toHaveLength(1)
    expect(sessions[0].session_id).toBe("parent-1")
  })

  test("excludes child sessions when filtering by project", () => {
    insertSessionWithParent(db, { session_id: "parent-1", project: "/proj", parent_id: null })
    insertSessionWithParent(db, { session_id: "child-1", project: "/proj", parent_id: "parent-1" })

    const sessions = querySessions(db, "/proj")
    expect(sessions).toHaveLength(1)
    expect(sessions[0].session_id).toBe("parent-1")
  })
})

// ── updateSessionStatus ─────────────────────────────────────
describe("updateSessionStatus", () => {
  let db: Database

  beforeEach(() => {
    db = createTestDb()
  })

  test("updates session status", () => {
    insertSession(db, { session_id: "test-session", status: "open" })

    updateSessionStatus(db, "test-session", "closed")

    const session = getSessionById(db, "test-session")
    expect(session?.status).toBe("closed")
  })

  test("does nothing if session doesn't exist", () => {
    updateSessionStatus(db, "nonexistent", "closed")
    // Should not throw
  })

  test("updates updated_at timestamp on status change", () => {
    const oldTimestamp = "2024-01-01T10:00:00"
    insertSession(db, {
      session_id: "test-session",
      status: "open",
      updated_at: oldTimestamp,
    })

    updateSessionStatus(db, "test-session", "stash")

    const session = getSessionById(db, "test-session")
    expect(session?.updated_at).not.toBe(oldTimestamp)
  })
})

// ── findSessionsByIdPrefix ──────────────────────────────────
describe("findSessionsByIdPrefix", () => {
  let db: Database

  beforeEach(() => {
    db = createTestDb()
  })

  test("finds sessions by prefix", () => {
    insertSession(db, { session_id: "abc-123" })
    insertSession(db, { session_id: "abc-456" })
    insertSession(db, { session_id: "def-789" })

    const sessions = findSessionsByIdPrefix(db, "abc")
    expect(sessions).toHaveLength(2)
    expect(sessions.every((s) => s.session_id.startsWith("abc"))).toBe(true)
  })

  test("returns empty array when no matches", () => {
    insertSession(db, { session_id: "abc-123" })

    const sessions = findSessionsByIdPrefix(db, "xyz")
    expect(sessions).toHaveLength(0)
  })
})

// ── getSessionById ──────────────────────────────────────────
describe("getSessionById", () => {
  let db: Database

  beforeEach(() => {
    db = createTestDb()
  })

  test("returns session by exact ID", () => {
    insertSession(db, { session_id: "test-session", title: "Test" })

    const session = getSessionById(db, "test-session")
    expect(session).not.toBeNull()
    expect(session?.title).toBe("Test")
  })

  test("returns null when session not found", () => {
    const session = getSessionById(db, "nonexistent")
    expect(session).toBeNull()
  })
})

// ── updateSessionDirectory ──────────────────────────────────
describe("updateSessionDirectory", () => {
  let db: Database

  beforeEach(() => {
    db = createFullTestDb()
  })

  test("updates project and cwd to new directory", () => {
    insertFullSession(db, { session_id: "test-session", project: "/old/dir", cwd: "/old/dir" })

    updateSessionDirectory(db, "test-session", "/new/dir")

    const session = db.query("SELECT * FROM session_status WHERE session_id = ?").get("test-session") as any
    expect(session?.project).toBe("/new/dir")
    expect(session?.cwd).toBe("/new/dir")
    expect(session?.updated_at).not.toBe("2024-01-01T10:00:00")
  })

  test("updates branch from new directory", () => {
    // branch cannot be fetched in tests (no real git), so it should be set to null
    insertFullSession(db, { session_id: "test-session", branch: "feature-branch" })

    updateSessionDirectory(db, "test-session", "/new/dir")

    const session = db.query("SELECT * FROM session_status WHERE session_id = ?").get("test-session") as any
    expect(session?.branch).toBeNull()
  })

  test("does nothing for non-existent session", () => {
    updateSessionDirectory(db, "nonexistent", "/new/dir")
    // Should not throw
  })
})
