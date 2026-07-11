import { Database } from "bun:sqlite"
import { mkdirSync, existsSync, appendFileSync } from "fs"
import { join } from "path"
import type { Plugin } from "@opencode-ai/plugin"
import { touchPolybarTrigger } from "./bin/lib/trigger"
import { TABLE_SQL, INDEXES_SQL, VIEW_SQL } from "./bin/lib/schema"
import {
  recordBusy,
  recordIdle,
  recordPermission,
  recordUserInput,
  setParentId,
} from "./bin/lib/writers"

// ── Exported helpers ─────────────────────────────────────────

/**
 * Marks all sessions of a given kitty instance as terminal_open=0.
 * Called from process.on('exit') so polybar stops showing colors for dead sessions.
 *
 * Exported for testability — tests invoke this directly without killing the process.
 * Uses synchronous db.run (required: process.on('exit') forbids async).
 * try/catch: DB might already be closed at exit time.
 */
export function cleanupOnExit(db: Database, kittyPid: number | null): void {
  diagLog(`[SESSION-DIAG] cleanupOnExit: called kittyPid=${kittyPid}`)
  if (!kittyPid || !db) return
  try {
    db.run(
      `UPDATE session_status SET terminal_open = 0 WHERE kitty_pid = ?`,
      [kittyPid],
    )
  } catch (e) {
    diagLog(`[SESSION-DIAG] cleanupOnExit: error ${e}`)
    // DB might already be closed, nothing we can do
  }
}

/**
 * Resolves the active OpenCode profile from the environment.
 * Returns 'personal' when OC_PROFILE is undefined or empty.
 * Exported as a pure function so tests can inject a custom env without touching process.env.
 *
 * @param env - environment object (default: process.env)
 */
export function resolveProfile(env: Record<string, string | undefined> = process.env): string {
  const v = env.OC_PROFILE
  return v && v.length > 0 ? v : "personal"
}

/**
 * Phase 06: writes the idle fact + triggers polybar immediately and after grace.
 * Extracted for testability. The handler calls this with the real touchPolybarTrigger.
 * Fire-and-forget: the nudge setTimeout is NOT stored in any map (no state, D4).
 *
 * @param scheduleTimeout - injectable for tests (default: real fire-and-forget setTimeout)
 */
export function applyIdleNudge(
  db: Database,
  sid: string,
  touch: () => void,
  scheduleTimeout: (fn: () => void, delay: number) => void = (fn, d) => { setTimeout(fn, d) },
): void {
  recordIdle(db, sid)
  touch()
  scheduleTimeout(touch, 3100)
}

/**
 * Routes "fact" events — those needing only `db` + `touchPolybarTrigger` — into
 * the appropriate fact-writer. Pure: no client, no async.
 * Returns `true` if the event was handled (so the caller can early-return).
 *
 * Extracted for testability. The plugin closure calls this after peeling off the
 * client-coupled `session.status` idle cost-update branch.
 *
 * Handled events:
 *   session.status (busy)  → recordBusy + touch
 *   permission.asked       → recordPermission + touch
 *   question.asked         → recordPermission + touch  (native `question` tool)
 *   question.v2.asked      → recordPermission + touch  (v2 variant)
 *   session.idle           → applyIdleNudge (writes idle fact + schedules nudge)
 *   message.updated (user) → recordUserInput + touch
 */
export function routeFactEvent(
  db: Database,
  event: any,
  touch: () => void,
  appendLog: (msg: string) => void = () => {},
): boolean {
  // ── session.status busy (idle handled in closure: needs client) ──────────
  if (event.type === "session.status" && event.properties?.status?.type === "busy") {
    const sid = event.properties.sessionID
    appendLog(`BUSY: sid=${sid}`)
    recordBusy(db, sid)
    touch()
    return true
  }

  // ── permission.asked ────────────────────────────────────────────────────
  if (event.type === "permission.asked") {
    const sid = event.properties.sessionID
    appendLog(`  → PERMISSION: sid=${sid}`)
    recordPermission(db, sid)
    touch()
    return true
  }

  // ── question.asked / question.v2.asked ──────────────────────────────────
  // OpenCode's native `question` tool fires these instead of `permission.asked`.
  // Treat identically: session needs a human answer → yellow/priority in polybar.
  if (event.type === "question.asked" || event.type === "question.v2.asked") {
    const sid = event.properties.sessionID
    appendLog(`  → QUESTION: sid=${sid}`)
    recordPermission(db, sid)
    touch()
    return true
  }

  // ── session.idle ────────────────────────────────────────────────────────
  // applyIdleNudge: writes last_idle_at + touches polybar + schedules 3.1 s nudge.
  if (event.type === "session.idle") {
    const sid = event.properties.sessionID
    appendLog(`  → IDLE(event): sid=${sid}`)
    applyIdleNudge(db, sid, touch)
    return true
  }

  // ── message.updated (user) ──────────────────────────────────────────────
  // No dedup: opencode re-emits are rare; recordUserInput is idempotent.
  if (event.type === "message.updated" && event.properties?.info?.role === "user") {
    const sid = event.properties.info.sessionID
    appendLog(`  → USER MSG: sid=${sid}`)
    recordUserInput(db, sid)
    touch()
    return true
  }

  return false
}

/**
 * Phase 09: lightweight backfill of parent_id for pre-existing child sessions.
 * Replaces rebuildChildMaps. No in-memory maps, no DB flags.
 * Uses UPDATE … WHERE parent_id IS NULL so it never overwrites an established relationship.
 * Fire-and-forget at startup: call with .then(touchPolybarTrigger).catch(() => {}).
 */
export async function backfillParentIds(client: any, db: Database): Promise<void> {
  try {
    const result = await client.session.list()
    const sessions: any[] = result?.data ?? []
    let count = 0
    for (const s of sessions) {
      if (!s.parentID || !s.id) continue
      const r = db.run(
        `UPDATE session_status SET parent_id = ? WHERE session_id = ? AND parent_id IS NULL`,
        [s.parentID, s.id],
      )
      if (r.changes > 0) count++
    }
    db.run("INSERT INTO _debug_log(ts, msg) VALUES(?, ?)", [
      new Date().toISOString(),
      `BACKFILL_PARENT_IDS: updated ${count} rows`,
    ])
  } catch (e) {
    try {
      db.run("INSERT INTO _debug_log(ts, msg) VALUES(?, ?)", [
        new Date().toISOString(),
        `BACKFILL_PARENT_IDS_ERROR: ${e}`,
      ])
    } catch {}
  }
}

let _debug = process.env.OC_SESSION_DEBUG === '1'

const diagLog = (msg: string) => {
  if (!_debug) return
  appendFileSync("/tmp/session-diag.log", `${new Date().toISOString()} ${msg}\n`)
}

const DB_DIR = join(
  process.env.HOME || "~",
  ".local",
  "share",
  "opencode",
)
const DB_PATH = join(DB_DIR, "session-tracker.db")

/**
 * Apply schema + all migrations to an open database connection.
 * Order (from plan.md "Migración y rollback"):
 *   1. CREATE TABLE IF NOT EXISTS  (full schema via TABLE_SQL)
 *   2. ALTERs for missing columns  (idempotent PRAGMA loop)
 *   3. INDEXES_SQL
 *   4. trigger propagate_priority_to_cwd
 *   5. _debug_log table
 *   6. DROP+CREATE VIEW            (VIEW_SQL — after columns guaranteed)
 *
 * Non-destructive: never drops columns or rows.
 * Exported for testing in isolation.
 */
export function runMigrations(db: Database): void {
  // 1. CREATE TABLE IF NOT EXISTS (full schema — safe on every startup)
  db.run(TABLE_SQL)

  // Migration: recreate table if CHECK constraint doesn't include 'stash' (very old DBs)
  const tableInfo = db.query("SELECT sql FROM sqlite_master WHERE type='table' AND name='session_status'").get() as { sql: string } | null
  if (tableInfo && !tableInfo.sql.includes("stash")) {
    db.run("ALTER TABLE session_status RENAME TO session_status_old")
    db.run(`
      CREATE TABLE session_status (
        session_id TEXT PRIMARY KEY,
        project    TEXT NOT NULL,
        title      TEXT DEFAULT '',
        status     TEXT DEFAULT 'open' CHECK(status IN ('open', 'closed', 'reopen', 'stash')),
        created_at TEXT DEFAULT (datetime('now')),
        updated_at TEXT DEFAULT (datetime('now'))
      )
    `)
    db.run("INSERT INTO session_status SELECT * FROM session_status_old")
    db.run("DROP TABLE session_status_old")
  }

  // 2. ADD missing columns (idempotent: skip if already present)
  const columns = db.query("PRAGMA table_info(session_status)").all() as { name: string }[]
  const NEW_COLS: Array<[string, string]> = [
    ["cost",                 "REAL DEFAULT 0"],
    ["wait_state",           "TEXT"],
    ["priority",             "INTEGER DEFAULT 0"],
    ["last_idle_at",         "TEXT"],
    ["last_user_input_at",   "TEXT"],
    ["was_busy_since_user",  "INTEGER DEFAULT 0"],
    ["terminal_open",        "INTEGER DEFAULT 0"],
    ["kitty_pid",            "INTEGER"],
    ["i3_mark",              "TEXT"],
    ["workspace_i3",         "INTEGER"],
    ["cwd",                  "TEXT"],
    ["branch",               "TEXT"],
    ["has_active_children",  "INTEGER DEFAULT 0"],
    // Phase 04: new fact columns (D2/D3)
    ["parent_id",            "TEXT"],
    ["last_busy_at",         "TEXT"],
    ["last_permission_at",   "TEXT"],
    // optional env-provided profile label
    ["profile",              "TEXT DEFAULT 'personal'"],
  ]
  for (const [name, def] of NEW_COLS) {
    if (!columns.some(c => c.name === name)) {
      db.run(`ALTER TABLE session_status ADD COLUMN ${name} ${def}`)
    }
  }

  // 3. Indexes (from schema.ts — includes idx_parent_id)
  for (const stmt of INDEXES_SQL) {
    db.run(stmt)
  }

  // 4. Trigger: propagate priority to all sessions in same cwd
  db.run(`
    CREATE TRIGGER IF NOT EXISTS propagate_priority_to_cwd
    AFTER UPDATE OF priority ON session_status
    WHEN NEW.priority != OLD.priority AND NEW.cwd IS NOT NULL
    BEGIN
      UPDATE session_status SET priority = NEW.priority
      WHERE cwd = NEW.cwd AND session_id != NEW.session_id;
    END
  `)

  // 5. Debug log table
  db.run("CREATE TABLE IF NOT EXISTS _debug_log(id INTEGER PRIMARY KEY, ts TEXT, msg TEXT, created_at TEXT DEFAULT (datetime('now')))")

  // 6. One-shot cleanup: mark legacy child rows that arrived before parent_id column existed.
  //    Signature of orphaned children: parent_id IS NULL AND title = '' AND project = ''.
  //    Idempotent — rows already marked 'orphaned' are unchanged; rows with real data untouched.
  db.run(`
    UPDATE session_status SET parent_id = 'orphaned'
    WHERE parent_id IS NULL AND title = '' AND project = ''
  `)

  // 7. VIEW_SQL — executed last so all columns are guaranteed to exist
  //    VIEW_SQL contains two statements (DROP IF EXISTS + CREATE); split and run each
  for (const stmt of VIEW_SQL.split(";").map((s) => s.trim()).filter(Boolean)) {
    db.run(stmt)
  }
}

function getDb(): Database {
  if (!existsSync(DB_DIR)) {
    mkdirSync(DB_DIR, { recursive: true })
  }
  const db = new Database(DB_PATH)
  db.run("PRAGMA journal_mode=WAL")
  db.run("PRAGMA busy_timeout=5000")
  runMigrations(db)
  return db
}

function upsertSession(
  db: Database,
  sessionId: string,
  project: string,
  title: string,
  status: string,
) {
  diagLog(`[SESSION-DIAG] upsertSession: sessionId=${sessionId} project=${project} title=${JSON.stringify(title)} status=${status}`)
  const r = db.run(
    `INSERT INTO session_status (session_id, project, title, status, created_at, updated_at)
     VALUES (?, ?, ?, ?, datetime('now'), datetime('now'))
     ON CONFLICT(session_id) DO UPDATE SET
       title = excluded.title,
       status = excluded.status,
       updated_at = datetime('now')`,
    [sessionId, project, title, status],
  )
  diagLog(`[SESSION-DIAG] upsertSession: done changes=${r.changes} lastInsertRowid=${r.lastInsertRowid}`)
}

// ── i3 tree helpers ───────────────────────────────────────────

/**
 * Walk the i3 tree and return the container node whose `window` field matches
 * `windowId` (X11 window ID, i.e. KITTY_WINDOW_ID).
 */
function findByWindowId(node: any, windowId: number): any {
  if (node.window === windowId) return node
  for (const child of (node.nodes || []).concat(node.floating_nodes || [])) {
    const found = findByWindowId(child, windowId)
    if (found) return found
  }
  return null
}

/**
 * Walk the i3 tree and return the `num` of the workspace that contains
 * the window identified by `windowId` (X11 window ID).
 *
 * Returns null if the window is not present in the tree.
 * Exported for testing.
 */
export function findWorkspaceAncestor(node: any, windowId: number): number | null {
  if (node.type === "workspace") {
    function hasWindow(n: any): boolean {
      if (n.window === windowId) return true
      for (const child of (n.nodes || []).concat(n.floating_nodes || [])) {
        if (hasWindow(child)) return true
      }
      return false
    }
    return hasWindow(node) ? node.num : null
  }
  for (const child of (node.nodes || []).concat(node.floating_nodes || [])) {
    const found = findWorkspaceAncestor(child, windowId)
    if (found !== null) return found
  }
  return null
}

/**
 * Capture i3/kitty context for a session:
 * - git branch from cwd
 * - workspace_i3: derived from the session's OWN window (resolved via xdotool → KITTY_PID),
 *   NOT the focused workspace — prevents corruption when focus has moved elsewhere.
 * - Assigns an oc_* i3 mark to the kitty window via [pid=...] selector.
 *
 * @param _getI3Tree          - injectable for tests; replaces Bun.spawnSync get_tree.
 * @param _resolveX11WindowId - injectable for tests; replaces `xdotool search --pid` call.
 *                              Returns the X11 window ID for the given PID, or null on failure.
 */
export async function captureContext(
  db: Database,
  session: any,
  appendLog?: (msg: string) => void,
  _getI3Tree?: () => any,
  _resolveX11WindowId?: (pid: number) => number | null,
) {
  const log = appendLog ?? (() => {})
  log(`CAPTURE_CONTEXT: sid=${session.id} starting`)
  const env = process.env
  const kittyPid = env.KITTY_PID ? parseInt(env.KITTY_PID) : null
  diagLog(`[SESSION-DIAG] captureContext: sid=${session.id} KITTY_PID=${env.KITTY_PID ?? 'undefined'}`)
  // Socket derivable: unix:@kitty-${kittyPid} — not stored.
  // X11 window ID is resolved via xdotool (KITTY_PID → X11 ID); i3 mark set via [pid=...].
  const resolveX11WindowId = _resolveX11WindowId ?? ((pid: number): number | null => {
    try {
      const result = Bun.spawnSync(["xdotool", "search", "--pid", String(pid)])
      const output = result.stdout.toString().trim()
      if (output) return parseInt(output.split('\n')[0])
    } catch {}
    return null
  })

  // Branch from cwd
  let branch: string | null = null
  try {
    const out = Bun.spawnSync(["git", "-C", process.cwd(), "rev-parse", "--abbrev-ref", "HEAD"])
    if (out.exitCode === 0) {
      const result = out.stdout.toString().trim()
      // Fallback if HEAD is detached (commit hash) — use directory basename
      branch = result === "HEAD" ? process.cwd().split("/").pop() ?? result : result
    }
  } catch (e) {
    diagLog(`[SESSION-DIAG] captureContext: git branch error ${e}`)
    log(`CAPTURE_CONTEXT: sid=${session.id} git branch error: ${e}`)
  }

  // Resolve X11 window ID via xdotool, then search i3 tree by that ID.
  // workspace_i3 is derived from the SESSION's own window, not the focused workspace —
  // this prevents corruption when focus has moved to a different workspace.
  const markName = `oc_${session.id.slice(4, 16)}`
  let ws_i3: number | null = null
  try {
    const treeJson = _getI3Tree
      ? _getI3Tree()
      : JSON.parse(Bun.spawnSync(["i3-msg", "-t", "get_tree"]).stdout.toString())

    if (kittyPid) {
      // Step 1: resolve X11 window ID from KITTY_PID via xdotool.
      // KITTY_WINDOW_ID is kitty's internal sequential ID (1,2,3…), NOT the X11 ID.
      // xdotool search --pid gives the real X11 window ID that i3 exposes in node.window.
      const x11WindowId = resolveX11WindowId(kittyPid)
      diagLog(`[SESSION-DIAG] captureContext: xdotool pid=${kittyPid} → x11WindowId=${x11WindowId}`)

      if (x11WindowId !== null) {
        // Step 2: find workspace from the session's own window (not the focused one)
        ws_i3 = findWorkspaceAncestor(treeJson, x11WindowId)
        diagLog(`[SESSION-DIAG] captureContext: x11WindowId=${x11WindowId} findWorkspaceAncestor=${ws_i3}`)

        if (ws_i3 === null) {
          // Window not found in tree — log tree summary to diagnose
          const workspaces = (treeJson?.nodes ?? []).flatMap((o: any) => o.nodes ?? []).filter((n: any) => n.type === "workspace")
          diagLog(`[SESSION-DIAG] captureContext: ws_i3=null tree workspaces=${workspaces.map((w: any) => `#${w.num}(wins=${JSON.stringify((w.nodes ?? []).map((n: any) => n.window))})`).join(', ')}`)
        } else {
          // Step 3: mark the kitty window via [pid=...] selector.
          // i3 resolves PID internally even though get_tree doesn't expose node.pid reliably.
          // Idempotent: if op -s already set the mark, setting it again is harmless.
          Bun.spawnSync(["i3-msg", `[pid=${kittyPid}] mark ${markName}`])
          diagLog(`[SESSION-DIAG] captureContext: marked window pid=${kittyPid} mark=${markName}`)
        }
      }
    } else {
      diagLog(`[SESSION-DIAG] captureContext: kittyPid=null skipping i3 window search`)
    }
    // If kittyPid absent or xdotool fails, ws_i3 stays null — better "no data" than wrong data.
  } catch (e) {
    diagLog(`[SESSION-DIAG] captureContext: i3 tree error ${e}`)
    log(`CAPTURE_CONTEXT: sid=${session.id} i3 tree error: ${e}`)
  }

  // Clean stale entries for the same kitty instance (handles session switching within opencode)
  if (kittyPid) {
    db.run(
      `UPDATE session_status SET terminal_open = 0
       WHERE kitty_pid = ? AND session_id <> ?`,
      [kittyPid, session.id]
    )
  }

  // Always update the non-workspace fields.
  const profile = resolveProfile()
  db.run(
    `UPDATE session_status SET
       terminal_open = 1,
       kitty_pid = ?, i3_mark = ?,
       cwd = ?, branch = ?,
       profile = ?
     WHERE session_id = ?`,
    [kittyPid, markName, process.cwd(), branch, profile, session.id]
  )
  // Only update workspace_i3 when we successfully determined it from the session's window.
  // If the window was not found (focus moved, window unmapped) we prefer "no update"
  // over writing a wrong workspace number.
  diagLog(`[SESSION-DIAG] captureContext: ws_i3 final=${ws_i3} — ${ws_i3 !== null ? 'executing UPDATE workspace_i3' : 'SKIPPING UPDATE workspace_i3 (null)'}`)
  if (ws_i3 !== null) {
    const rws = db.run(
      `UPDATE session_status SET workspace_i3 = ? WHERE session_id = ?`,
      [ws_i3, session.id]
    )
    diagLog(`[SESSION-DIAG] captureContext: UPDATE workspace_i3 changes=${rws.changes}`)
  }
  log(`CAPTURE_CONTEXT: sid=${session.id} result: workspace=${ws_i3} mark=${markName} kitty_pid=${kittyPid} terminal_open=1`)
  diagLog(`[SESSION-DIAG] captureContext: done sid=${session.id} workspace=${ws_i3} mark=${markName} kittyPid=${kittyPid}`)
}

async function exitOpencode(client: any) {
  await client.tui.publish({
    body: {
      type: "tui.command.execute" as const,
      properties: { command: "app.exit" },
    },
  })
}

async function updateSessionCost(client: any, db: Database, sessionID: string): Promise<void> {
  const exists = db
    .query("SELECT 1 FROM session_status WHERE session_id = ?")
    .get(sessionID)
  if (!exists) return

  const result = await client.session.messages({ path: { id: sessionID } })
  const messages = result?.data ?? []

  const totalCost = messages
    .filter((m: any) => m.info?.role === "assistant")
    .reduce((sum: number, m: any) => sum + (m.info?.cost ?? 0), 0)

  db.run(
    "UPDATE session_status SET cost = ? WHERE session_id = ?",
    [totalCost, sessionID],
  )
}

export const SessionTracker: Plugin = async ({ directory, client }) => {
  const db = getDb()
  // Marker: log every time the plugin initializes so we can detect server restarts
  db.run("INSERT INTO _debug_log(ts, msg) VALUES(?, ?)", [new Date().toISOString(), `PLUGIN LOADED pid=${process.pid} dir=${directory}`])

  // Capture kittyPid once at startup — stable for the lifetime of this process.
  const kittyPid = process.env.KITTY_PID ? parseInt(process.env.KITTY_PID) : null

  // Register exit cleanup once, at plugin init (not per-event).
  // process.on('exit') is synchronous — db.run is safe here.
  // SIGTERM does NOT auto-trigger 'exit' in Bun, so we catch it explicitly and
  // call process.exit(0) to flow through the exit handler.
  process.on("exit", () => cleanupOnExit(db, kittyPid))
  process.on("SIGTERM", () => process.exit(0))

  // Backfill parent_id for pre-existing child sessions (fire-and-forget, replaces rebuildChildMaps).
  // Cannot await here: client.session.list() deadlocks during server bootstrap.
  backfillParentIds(client, db)
    .then(() => touchPolybarTrigger())
    .catch(() => {})  // errors already logged inside backfillParentIds

  return {
    config: async (config: any) => {
      if (!config.command) config.command = {}
      config.command["archive-session"] = {
        template: "",
        description: "Archive current session",
      }
      config.command["stash-session"] = {
        template: "",
        description: "Stash current session",
      }

    },

    "command.execute.before": async (
      input: { command: string; sessionID: string; arguments: string },
      _output: any,
    ) => {

      if (input.command === "archive-session") {
        db.run("INSERT INTO _debug_log(ts, msg) VALUES(?, ?)", [new Date().toISOString(), `COMMAND: archive-session sid=${input.sessionID}`])
        db.run(
          `UPDATE session_status SET status = 'closed', terminal_open = 0
           WHERE session_id = ?`,
          [input.sessionID],
        )
        await client.tui.showToast({
          body: { message: "Session archived ✔", variant: "success" },
        })
        await exitOpencode(client)
        throw new Error("__session_tracker_handled__")
      }
      if (input.command === "stash-session") {
        db.run("INSERT INTO _debug_log(ts, msg) VALUES(?, ?)", [new Date().toISOString(), `COMMAND: stash-session sid=${input.sessionID}`])
        db.run(
          `UPDATE session_status SET status = 'stash', terminal_open = 0
           WHERE session_id = ?`,
          [input.sessionID],
        )
        await client.tui.showToast({
          body: { message: "Session stashed 📌", variant: "info" },
        })
        await exitOpencode(client)
        throw new Error("__session_tracker_handled__")
      }
    },

    event: async ({ event }: { event: any }) => {
      try {
        const appendLog = (msg: string) => {
          const now = new Date().toISOString().slice(11, 23)
          try { db.run("INSERT INTO _debug_log(ts, msg) VALUES(?, ?)", [now, msg]) } catch {}
        }
        appendLog(`EVENT: ${event.type} | props: ${JSON.stringify(event.properties).slice(0, 200)}`)

        // ── session.status idle: needs client (cost update) — handle before routeFactEvent ──
        if (event.type === "session.status") {
          const t = event.properties?.status?.type
          const sid = event.properties.sessionID
          if (t === "idle") {
            appendLog(`  → IDLE(status): record idle fact + cost update for ${sid}`)
            // Record the idle fact here too — `session.idle` is unreliable and may not
            // fire. Without this, a session that finished after the user's last input
            // keeps last_user_input_at as the newest fact, the view resolves to NULL,
            // and polybar fails-open to red. applyIdleNudge (not bare recordIdle) is
            // required: it re-touches polybar past the view's 3s grace window so the
            // slot actually repaints green instead of staying red until the next event.
            applyIdleNudge(db, sid, touchPolybarTrigger)
            updateSessionCost(client, db, sid).catch((e) => {
              appendLog(`ERROR: updateSessionCost failed for ${sid}: ${e}`)
            })
            return
          }
          // busy falls through to routeFactEvent below
        }

        // Dispatch fact events (pure: db + polybar touch only). Early-return if handled.
        if (routeFactEvent(db, event, touchPolybarTrigger, appendLog)) return

        // ── session events shared by top-level and children ─────────────────────
        const session = event.properties?.info

        // session.deleted: remove row for ANY session (top-level or child).
        // The view auto-heals: parent no longer sees the child in its override computation.
        if (event.type === "session.deleted") {
          const sessionId = session?.id ?? event.properties?.sessionID ?? '?'
          appendLog(`SESSION_DELETED: sid=${sessionId}`)
          db.run("DELETE FROM session_status WHERE session_id = ?", [sessionId])
        }

        // session.created: persist parent_id for child sessions.
        // The child row may not yet exist; backfillParentIds + session.updated cover the fallback.
        if (event.type === "session.created" && session?.parentID && session.id) {
          appendLog(`CHILD_CREATED: child=${session.id} parent=${session.parentID}`)
          setParentId(db, session.id, session.parentID)
        }

        // session.updated: persist parent_id for all sessions (covers late-child scenario, D2).
        if (event.type === "session.updated" && session?.id) {
          setParentId(db, session.id, session.parentID ?? null)
        }

        // ── top-level sessions only (ignore child sessions) ─────────────────────
        if (!session || session.parentID) return

        if (event.type === "session.created") {
          appendLog(`SESSION_CREATED: id=${session.id} project=${session.directory || '?'}`)
          diagLog(`[SESSION-DIAG] session.created: ${JSON.stringify({ id: session.id, parentID: session.parentID, directory: session.directory, title: session.title, status: session.status, share: session.share, model: session.model, created: session.created, updated: session.updated })}`)
          upsertSession(db, session.id, session.directory, session.title, "open")
          await captureContext(db, session, appendLog)
          // Inherit priority from last session in same cwd
          if (session.directory) {
            const lastPriority = db.query(
              `SELECT priority FROM session_status
               WHERE cwd = ? AND session_id != ? AND priority > 0
               ORDER BY updated_at DESC LIMIT 1`
            ).get(session.directory, session.id) as { priority: number } | null
            if (lastPriority) {
              db.run(
                `UPDATE session_status SET priority = ? WHERE session_id = ?`,
                [lastPriority.priority, session.id]
              )
            }
          }
        }

        if (event.type === "session.updated") {
          diagLog(`[SESSION-DIAG] session.updated: ${JSON.stringify({ id: session.id, parentID: session.parentID, directory: session.directory, title: session.title, status: session.status, share: session.share, model: session.model, created: session.created, updated: session.updated })}`)
          const existing = db
            .query("SELECT status FROM session_status WHERE session_id = ?")
            .get(session.id) as { status: string } | null

          appendLog(`SESSION_UPDATED: sid=${session.id} existing_status=${existing?.status ?? 'null'}`)
          if (existing && (existing.status === "closed" || existing.status === "stash")) {
            appendLog(`SESSION_UPDATED: sid=${session.id} → reopen (was ${existing.status})`)
            db.run(
              `UPDATE session_status SET status = 'reopen', title = ?, project = ?, updated_at = datetime('now')
               WHERE session_id = ?`,
              [session.title, process.cwd(), session.id],
            )
          } else if (existing) {
            db.run(
              `UPDATE session_status SET title = ?, project = ?, updated_at = datetime('now')
               WHERE session_id = ?`,
              [session.title, process.cwd(), session.id],
            )
          } else {
            // Session not tracked yet (created before plugin install), track it now
            appendLog(`SESSION_UPDATED: sid=${session.id} → new (not tracked yet), inserting as open`)
            upsertSession(db, session.id, session.directory, session.title, "open")
          }
          appendLog(`SESSION_UPDATED: sid=${session.id} calling captureContext`)
          await captureContext(db, session, appendLog)
        }
      } catch (e) {
        // Silently fail to avoid breaking opencode
        diagLog(`[SESSION-DIAG] event handler threw: ${e}`)
        try { db.run("INSERT INTO _debug_log(ts, msg) VALUES(?, ?)", [new Date().toISOString(), `ERROR: event handler threw: ${e}`]) } catch {}
      }
    },
  }
}
