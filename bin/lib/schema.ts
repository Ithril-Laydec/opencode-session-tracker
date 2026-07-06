import type { Database } from "bun:sqlite"

/**
 * Source-of-truth DDL for session_status.
 * CREATE TABLE IF NOT EXISTS — safe to run on every startup.
 *
 * Layout:
 *   - Context columns  : identity + display info (never derived)
 *   - Inert compat cols: wait_state / has_active_children / was_busy_since_user
 *                        kept for backward compat (D7); dropped in phase 12
 *   - Fact columns     : timestamps written by the plugin, never computed
 *                        (the view derives state from these in phases 02–03)
 */
export const TABLE_SQL = `
CREATE TABLE IF NOT EXISTS session_status (
  -- Context (identity + display)
  session_id           TEXT PRIMARY KEY,
  project              TEXT NOT NULL,
  title                TEXT DEFAULT '',
  status               TEXT DEFAULT 'open'
                           CHECK(status IN ('open', 'closed', 'reopen', 'stash')),
  created_at           TEXT DEFAULT (datetime('now')),
  updated_at           TEXT DEFAULT (datetime('now')),
  cost                 REAL DEFAULT 0,
  priority             INTEGER DEFAULT 0,
  terminal_open        INTEGER DEFAULT 0,
  kitty_pid            INTEGER,
  i3_mark              TEXT,
  workspace_i3         INTEGER,
  cwd                  TEXT,
  branch               TEXT,
  profile              TEXT DEFAULT 'personal',

  -- Inert compat columns (D7 — not read by new code; drop in phase 12)
  wait_state           TEXT,
  has_active_children  INTEGER DEFAULT 0,
  was_busy_since_user  INTEGER DEFAULT 0,

  -- Fact columns (D2/D3 — only written, never computed by the plugin)
  parent_id            TEXT,                        -- NULL = top-level session
  last_busy_at         TEXT,                        -- written on session.status busy
  last_idle_at         TEXT,                        -- written on session.idle
  last_user_input_at   TEXT,                        -- written on message.updated (role=user)
  last_permission_at   TEXT                         -- written on permission.asked
)
`

/**
 * Indexes for the session_status table.
 * idx_parent_id enables efficient recursive ancestor lookups in the view (D3).
 * Partial index (WHERE parent_id IS NOT NULL) keeps it tight for top-level rows.
 */
export const INDEXES_SQL = [
  `CREATE INDEX IF NOT EXISTS idx_workspace     ON session_status(workspace_i3)`,
  `CREATE INDEX IF NOT EXISTS idx_terminal_open ON session_status(terminal_open)`,
  `CREATE INDEX IF NOT EXISTS idx_parent_id     ON session_status(parent_id) WHERE parent_id IS NOT NULL`,
]

/**
 * session_state VIEW — derives wait_state from fact timestamps + child override.
 *
 * Phase 02: self_state CTE (5-branch CASE, no child recursion).
 *   wait_state = self_state
 * Phase 03: adds busy_leaves + ancestors_busy (WITH RECURSIVE); child override.
 *
 * Precedence (self_state):
 *   1. permission  P non-null AND P >= B, I, U
 *   2. idle        I non-null AND I > B AND I >= U AND I <= now-3s
 *   3. busy        B non-null AND B >= I AND B >= U
 *   4. busy        I non-null AND I > B AND I >= U AND I > now-3s  (grace window)
 *   5. NULL        everything else
 *
 * Child override: if any transitive descendant is busy/permission AND
 *   its COALESCE(last_busy_at, last_permission_at) > now-15min → parent = 'busy'.
 *
 * Two SQL statements separated by ';' — executed in sequence by applySchema.
 */
export const VIEW_SQL = `
DROP VIEW IF EXISTS session_state;
CREATE VIEW session_state AS
WITH RECURSIVE
self AS (
  SELECT
    s.session_id, s.parent_id, s.project, s.title, s.status, s.cost, s.priority,
    s.created_at, s.updated_at, s.terminal_open, s.kitty_pid, s.i3_mark,
    s.workspace_i3, s.cwd, s.branch,
    s.last_busy_at, s.last_idle_at, s.last_user_input_at, s.last_permission_at,
    CASE
      WHEN s.last_permission_at IS NOT NULL
       AND s.last_permission_at >= COALESCE(s.last_busy_at,       '0')
       AND s.last_permission_at >= COALESCE(s.last_idle_at,        '0')
       AND s.last_permission_at >= COALESCE(s.last_user_input_at,  '0')
        THEN 'permission'
      WHEN s.last_idle_at IS NOT NULL
       AND s.last_idle_at >= COALESCE(s.last_busy_at,      '0')
       AND s.last_idle_at >= COALESCE(s.last_user_input_at, '0')
       AND s.last_idle_at <= datetime('now', '-3 seconds')
        THEN 'idle'
      WHEN s.last_busy_at IS NOT NULL
       AND s.last_busy_at >= COALESCE(s.last_idle_at,       '0')
       AND s.last_busy_at >= COALESCE(s.last_user_input_at, '0')
        THEN 'busy'
      WHEN s.last_idle_at IS NOT NULL
       AND s.last_idle_at >= COALESCE(s.last_busy_at,      '0')
       AND s.last_idle_at >= COALESCE(s.last_user_input_at, '0')
       AND s.last_idle_at >  datetime('now', '-3 seconds')
        THEN 'busy'
      ELSE NULL
    END AS self_state
  FROM session_status s
),
busy_leaves AS (
  SELECT session_id, parent_id FROM self
  WHERE self_state IN ('busy', 'permission')
    AND COALESCE(last_busy_at, last_permission_at, '0') > datetime('now', '-15 minutes')
),
ancestors_busy(sid) AS (
  SELECT parent_id FROM busy_leaves WHERE parent_id IS NOT NULL
  UNION
  SELECT s.parent_id FROM self s
  JOIN ancestors_busy a ON s.session_id = a.sid
  WHERE s.parent_id IS NOT NULL
)
SELECT
  self.*,
  CASE WHEN self.session_id IN (SELECT sid FROM ancestors_busy)
       THEN 'busy' ELSE self.self_state END AS wait_state
FROM self
`

/**
 * Apply the schema to an open database connection.
 * Idempotent: safe to call on every startup.
 * Executes: TABLE_SQL → INDEXES_SQL → VIEW_SQL (drop+create view).
 */
export function applySchema(db: Database): void {
  db.run(TABLE_SQL)
  for (const stmt of INDEXES_SQL) {
    db.run(stmt)
  }
  // VIEW_SQL contains two statements (DROP + CREATE); split and run each
  for (const stmt of VIEW_SQL.split(";").map((s) => s.trim()).filter(Boolean)) {
    db.run(stmt)
  }
}
