import { Database } from "bun:sqlite"
import { existsSync } from "fs"
import { join } from "path"
import type { Session, SessionStatus } from "./types"

export const DB_PATH = join(
  process.env.HOME || "~",
  ".local",
  "share",
  "opencode",
  "session-tracker.db",
)

/**
 * Get database instance or null if not exists
 */
export function getDb(): Database | null {
  if (!existsSync(DB_PATH)) {
    return null
  }
  const db = new Database(DB_PATH)
  db.run("PRAGMA journal_mode=WAL")
  db.run("PRAGMA busy_timeout=5000")
  return db
}

/**
 * Query sessions with optional project filter
 * Sessions are ordered by status (open/reopen first) then by updated_at
 */
export function querySessions(db: Database, filterProject?: string | null): Session[] {
  if (filterProject) {
    return db
      .query(
        `SELECT * FROM session_status WHERE project = ? AND parent_id IS NULL
         ORDER BY
           CASE WHEN status IN ('open', 'reopen') THEN 0
                WHEN status = 'stash' THEN 1
                ELSE 2 END,
           updated_at DESC`,
      )
      .all(filterProject) as Session[]
  }

  return db
    .query(
      `SELECT * FROM session_status WHERE parent_id IS NULL
       ORDER BY
         CASE WHEN status IN ('open', 'reopen') THEN 0
              WHEN status = 'stash' THEN 1
              ELSE 2 END,
         updated_at DESC`,
    )
    .all() as Session[]
}

/**
 * Update session status
 */
export function updateSessionStatus(
  db: Database,
  sessionId: string,
  status: SessionStatus,
): void {
  db.run(
    `UPDATE session_status SET status = ?, updated_at = datetime('now') WHERE session_id = ?`,
    [status, sessionId],
  )
}

/**
 * Find sessions matching ID prefix
 */
export function findSessionsByIdPrefix(
  db: Database,
  prefix: string,
): Session[] {
  return db
    .query("SELECT * FROM session_status WHERE session_id LIKE ?")
    .all(`${prefix}%`) as Session[]
}

/**
 * Get single session by ID
 */
export function getSessionById(db: Database, sessionId: string): Session | null {
  return (
    (db
      .query("SELECT * FROM session_status WHERE session_id = ?")
      .get(sessionId) as Session) || null
  )
}

/**
 * Query open/active sessions with terminal open, sorted by priority DESC
 */
export function loadOpenSessions(db: Database): Session[] {
  return db
    .query(
      `SELECT * FROM session_status
       WHERE terminal_open = 1 AND status IN ('open', 'reopen')
       ORDER BY priority DESC`,
    )
    .all() as Session[]
}

/**
 * Update session project, cwd, and reset branch to null
 * Used when opening a session from a different directory than it was created in
 */
export function updateSessionDirectory(
  db: Database,
  sessionId: string,
  newDirectory: string,
): void {
  db.run(
    `UPDATE session_status SET project = ?, cwd = ?, branch = NULL, updated_at = datetime('now')
     WHERE session_id = ?`,
    [newDirectory, newDirectory, sessionId],
  )
}

/**
 * Swap priority values between two sessions
 */
export function swapPriority(
  db: Database,
  sidA: string,
  prioA: number,
  sidB: string,
  prioB: number,
): void {
  db.transaction(() => {
    db.run("UPDATE session_status SET priority = ? WHERE session_id = ?", [prioB, sidA])
    db.run("UPDATE session_status SET priority = ? WHERE session_id = ?", [prioA, sidB])
  })()
}
