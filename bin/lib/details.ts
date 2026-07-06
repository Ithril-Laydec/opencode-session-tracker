import { Database } from "bun:sqlite"
import { existsSync } from "fs"
import { join } from "path"
import type { DetailLine } from "./types"

// ── Module-scope cache (permanent, no TTL) ─────────────────
export const detailCache = new Map<string, DetailLine[]>()

// ── Opencode DB path ───────────────────────────────────────
const OPENCODE_DB_PATH = join(
  process.env.HOME || "~",
  ".local",
  "share",
  "opencode",
  "opencode.db",
)

// ── Lazy DB connection ─────────────────────────────────────
let _db: Database | null = null

function getOpencodeDb(): Database | null {
  if (_db) return _db
  if (!existsSync(OPENCODE_DB_PATH)) return null
  _db = new Database(OPENCODE_DB_PATH, { readonly: true })
  _db.run("PRAGMA journal_mode=WAL")
  _db.run("PRAGMA busy_timeout=5000")
  return _db
}

/**
 * Row shape returned by our SQLite query for tool parts.
 */
interface ToolPartRow {
  session_id: string
  tool: string
  skill_name: string | null
  file_path: string | null
  time_start: number | null
  msg_created: number | null
}

/**
 * Query the opencode database directly for skill loads and .md reads
 * in a given session (and optionally its child sessions).
 */
function querySessionDetails(
  db: Database,
  sessionId: string,
  agentLabel: string,
): DetailLine[] {
  const details: DetailLine[] = []

  const rows = db
    .query<ToolPartRow, [string]>(
      `SELECT
         p.session_id,
         json_extract(p.data, '$.tool') as tool,
         json_extract(p.data, '$.state.input.name') as skill_name,
         json_extract(p.data, '$.state.input.filePath') as file_path,
         json_extract(p.data, '$.state.time.start') as time_start,
         m.time_created as msg_created
       FROM part p
       JOIN message m ON m.id = p.message_id
       WHERE p.session_id = ?
         AND json_extract(p.data, '$.type') = 'tool'
         AND (
           json_extract(p.data, '$.tool') = 'skill'
           OR (
             json_extract(p.data, '$.tool') = 'read'
             AND json_extract(p.data, '$.state.input.filePath') LIKE '%.md'
           )
         )
       ORDER BY COALESCE(json_extract(p.data, '$.state.time.start'), m.time_created)`,
    )
    .all(sessionId)

  for (const row of rows) {
    const ts = row.time_start ?? row.msg_created ?? undefined
    if (row.tool === "skill") {
      details.push({
        agent: agentLabel,
        action: "skill",
        name: row.skill_name || "unknown",
        timestamp: ts ?? undefined,
      })
    } else if (row.tool === "read") {
      const filePath = row.file_path || ""
      const basename = filePath.split("/").pop() || filePath
      details.push({
        agent: agentLabel,
        action: "read",
        name: basename,
        timestamp: ts ?? undefined,
      })
    }
  }

  return details
}

/**
 * Parse messages array to extract skill loads and .md reads.
 * Kept for backward compatibility and testing.
 */
export function parseMessages(
  messages: Array<{ info: any; parts: Array<any> }>,
  agentLabel: string,
): DetailLine[] {
  const details: DetailLine[] = []

  for (const msg of messages) {
    for (const part of msg.parts) {
      if (part.type !== "tool") continue

      const toolName: string = part.tool || ""
      const state = part.state
      if (!state) continue

      // Extract input from any state variant
      const input = state.input || {}

      if (toolName === "skill") {
        // Skill load: extract name from input
        const name = input.name || "unknown"
        details.push({
          agent: agentLabel,
          action: "skill",
          name,
        })
      } else if (toolName === "read") {
        // File read: only .md files
        const filePath: string = input.filePath || input.path || ""
        if (filePath.endsWith(".md")) {
          const basename = filePath.split("/").pop() || filePath
          details.push({
            agent: agentLabel,
            action: "read",
            name: basename,
          })
        }
      }
    }
  }

  return details
}

/**
 * Fetch session details (skill loads + .md reads) from the opencode SQLite DB.
 * Results are cached permanently in detailCache.
 */
export async function fetchSessionDetails(
  sessionId: string,
): Promise<DetailLine[]> {
  // Check cache first
  const cached = detailCache.get(sessionId)
  if (cached) return cached

  const db = getOpencodeDb()
  if (!db) {
    detailCache.set(sessionId, [])
    return []
  }

  // Query main session
  const allDetails: DetailLine[] = querySessionDetails(db, sessionId, "main")

  // Query child sessions (subagents)
  try {
    const children = db
      .query<{ id: string }, [string]>(
        "SELECT id FROM session WHERE parent_id = ? ORDER BY time_created",
      )
      .all(sessionId)

    for (let i = 0; i < children.length; i++) {
      const label = `sub-${i + 1}`
      const childDetails = querySessionDetails(db, children[i].id, label)
      allDetails.push(...childDetails)
    }
  } catch (_) {
    // No children or query error — continue with main details only
  }

  // Sort all details chronologically (items without timestamps go last)
  allDetails.sort((a, b) => {
    const ta = a.timestamp ?? Number.MAX_SAFE_INTEGER
    const tb = b.timestamp ?? Number.MAX_SAFE_INTEGER
    return ta - tb
  })

  // Cache and return
  detailCache.set(sessionId, allDetails)
  return allDetails
}
