import type { Database } from "bun:sqlite"

/**
 * Fact-writers for session_status.
 *
 * Rules (plan.md D1/D6):
 * - Each function writes ONE fact (timestamp or parent_id) + updated_at.
 * - NEVER writes wait_state or any derived column — those come from the view.
 * - All functions are pure (no side-effects beyond the DB write).
 *
 * Phase 05. Wired into the event handler in phase 06.
 */

/**
 * Mark a session as busy.
 * INSERT…ON CONFLICT DO UPDATE so it handles sessions that predate plugin load
 * (replaces applyBusyUpsert).
 */
export function recordBusy(db: Database, sid: string): void {
  db.run(
    `INSERT INTO session_status (session_id, project, status, last_busy_at, updated_at)
     VALUES (?, '', 'open', datetime('now'), datetime('now'))
     ON CONFLICT(session_id) DO UPDATE SET
       last_busy_at = datetime('now'),
       updated_at   = datetime('now')`,
    [sid],
  )
}

/**
 * Record the moment a session goes idle (agent finished its turn).
 */
export function recordIdle(db: Database, sid: string): void {
  db.run(
    `UPDATE session_status SET
       last_idle_at = datetime('now'),
       updated_at   = datetime('now')
     WHERE session_id = ?`,
    [sid],
  )
}

/**
 * Record that a permission request was raised.
 */
export function recordPermission(db: Database, sid: string): void {
  db.run(
    `UPDATE session_status SET
       last_permission_at = datetime('now'),
       updated_at         = datetime('now')
     WHERE session_id = ?`,
    [sid],
  )
}

/**
 * Record a new user message (role=user).
 */
export function recordUserInput(db: Database, sid: string): void {
  db.run(
    `UPDATE session_status SET
       last_user_input_at = datetime('now'),
       updated_at         = datetime('now')
     WHERE session_id = ?`,
    [sid],
  )
}

/**
 * Set the parent session ID.
 * Guard: if parentId is null, only updates when parent_id IS already NULL
 * (prevents clearing an established relationship with a null from a late event).
 */
export function setParentId(db: Database, sid: string, parentId: string | null): void {
  db.run(
    `UPDATE session_status SET
       parent_id  = CASE WHEN ? IS NOT NULL THEN ? ELSE parent_id END,
       updated_at = datetime('now')
     WHERE session_id = ?`,
    [parentId, parentId, sid],
  )
}
