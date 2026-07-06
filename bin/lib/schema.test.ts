import { describe, test, expect } from "bun:test"
import { Database } from "bun:sqlite"
import { applySchema } from "./schema"

function freshDb(): Database {
  const db = new Database(":memory:")
  applySchema(db)
  return db
}

/** Insert a row with only the fact timestamps set (nulls for unset) */
function insertFacts(
  db: Database,
  opts: {
    session_id?: string
    project?: string
    parent_id?: string | null
    last_busy_at?: string | null
    last_idle_at?: string | null
    last_user_input_at?: string | null
    last_permission_at?: string | null
  },
): void {
  const id = opts.session_id ?? "s1"
  const project = opts.project ?? "/proj"
  db.run(
    `INSERT OR REPLACE INTO session_status
       (session_id, project, parent_id, last_busy_at, last_idle_at,
        last_user_input_at, last_permission_at)
     VALUES (?, ?, ?, ?, ?, ?, ?)`,
    [
      id,
      project,
      opts.parent_id ?? null,
      opts.last_busy_at ?? null,
      opts.last_idle_at ?? null,
      opts.last_user_input_at ?? null,
      opts.last_permission_at ?? null,
    ],
  )
}

/** Fixed old timestamp well outside any grace window */
const OLD = "2020-01-01 00:00:00"

/** Returns datetime string that SQLite will accept for 'now minus N seconds' */
function nowMinus(seconds: number): string {
  // Use a literal SQL expression executed against the DB
  // We compute it here by formatting a date relative to now
  const d = new Date(Date.now() - seconds * 1000)
  return d.toISOString().replace("T", " ").replace(/\.\d+Z$/, "")
}

function getWaitState(db: Database, session_id = "s1"): string | null {
  const row = db
    .query("SELECT wait_state FROM session_state WHERE session_id = ?")
    .get(session_id) as { wait_state: string | null } | null
  return row?.wait_state ?? null
}

function getSelfState(db: Database, session_id = "s1"): string | null {
  const row = db
    .query("SELECT self_state FROM session_state WHERE session_id = ?")
    .get(session_id) as { self_state: string | null } | null
  return row?.self_state ?? null
}

describe("schema", () => {
  test("applySchema creates session_status with all required columns", () => {
    const db = freshDb()
    const cols = db.query("PRAGMA table_info(session_status)").all() as Array<{ name: string }>
    const names = cols.map((c) => c.name)

    // Context columns
    expect(names).toContain("session_id")
    expect(names).toContain("project")
    expect(names).toContain("title")
    expect(names).toContain("status")
    expect(names).toContain("created_at")
    expect(names).toContain("updated_at")
    expect(names).toContain("cost")
    expect(names).toContain("priority")
    expect(names).toContain("terminal_open")
    expect(names).toContain("kitty_pid")
    expect(names).toContain("i3_mark")
    expect(names).toContain("workspace_i3")
    expect(names).toContain("cwd")
    expect(names).toContain("branch")

    // Inert compat columns (D7)
    expect(names).toContain("wait_state")
    expect(names).toContain("has_active_children")
    expect(names).toContain("was_busy_since_user")

    // New fact columns
    expect(names).toContain("parent_id")
    expect(names).toContain("last_busy_at")
    expect(names).toContain("last_idle_at")
    expect(names).toContain("last_user_input_at")
    expect(names).toContain("last_permission_at")

    // Profile column (Phase Fase-3)
    expect(names).toContain("profile")
  })

  test("profile column defaults to 'personal' on INSERT without explicit value", () => {
    const db = freshDb()
    db.run(`INSERT INTO session_status (session_id, project) VALUES ('prof-def-1', '/proj')`)
    const row = db
      .query("SELECT profile FROM session_status WHERE session_id='prof-def-1'")
      .get() as { profile: string }
    expect(row.profile).toBe("personal")
  })

  test("applySchema is idempotent", () => {
    const db = new Database(":memory:")
    expect(() => applySchema(db)).not.toThrow()
    expect(() => applySchema(db)).not.toThrow()
  })

  test("idx_parent_id index exists after applySchema", () => {
    const db = freshDb()
    const indexes = db
      .query("PRAGMA index_list(session_status)")
      .all() as Array<{ name: string }>
    const names = indexes.map((i) => i.name)
    expect(names).toContain("idx_parent_id")
  })

  // ──────────────────────────────────────────────────────────────────────────
  // Phase 02 — session_state view: self_state (no child override)
  // ──────────────────────────────────────────────────────────────────────────

  describe("session_state view — self_state (phase 02)", () => {
    test("todo NULL → wait_state NULL", () => {
      const db = freshDb()
      insertFacts(db, {})
      expect(getWaitState(db)).toBeNull()
    })

    test("solo U set → wait_state NULL (fresco, agente no empezó)", () => {
      const db = freshDb()
      insertFacts(db, { last_user_input_at: OLD })
      expect(getWaitState(db)).toBeNull()
    })

    test("B máx sin I → wait_state busy", () => {
      const db = freshDb()
      insertFacts(db, { last_busy_at: OLD })
      expect(getWaitState(db)).toBe("busy")
    })

    test("B luego I=now (en gracia <3s) → wait_state busy (asentándose)", () => {
      const db = freshDb()
      // I is the most recent but within grace window → stays busy
      insertFacts(db, {
        last_busy_at: OLD,
        last_idle_at: nowMinus(1), // 1s ago — inside 3s grace
      })
      expect(getWaitState(db)).toBe("busy")
    })

    test("B luego I=now-10s (fuera de gracia) → wait_state idle", () => {
      const db = freshDb()
      insertFacts(db, {
        last_busy_at: OLD,
        last_idle_at: nowMinus(10), // 10s ago — outside 3s grace
      })
      expect(getWaitState(db)).toBe("idle")
    })

    test("P máx (sin B/I) → wait_state permission", () => {
      const db = freshDb()
      insertFacts(db, { last_permission_at: nowMinus(5) })
      expect(getWaitState(db)).toBe("permission")
    })

    test("P máx con B e I recientes → wait_state permission (prioridad 1)", () => {
      const db = freshDb()
      insertFacts(db, {
        last_busy_at: OLD,
        last_idle_at: OLD,
        last_permission_at: nowMinus(2), // P is most recent
      })
      expect(getWaitState(db)).toBe("permission")
    })

    test("empate I==B mismo segundo (fuera de gracia) → wait_state idle (no stuck)", () => {
      // Bug confirmado en DB real (20:19:25): busy+idle en el mismo segundo de SQLite.
      // Con I > B (estricto) el estado quedaba stuck-busy hasta la red de 15min.
      // Fix: cambiar > a >= — cuando I==B el idle emitido último gana.
      const db = freshDb()
      const ts = nowMinus(20) // 20s atrás, fuera de gracia
      insertFacts(db, { last_busy_at: ts, last_idle_at: ts })
      expect(getWaitState(db)).toBe("idle")
    })

    test("empate I==B mismo segundo DENTRO de gracia → wait_state busy (grace window)", () => {
      // Mismo segundo pero reciente (1s atrás) → sigue en gracia → busy
      const db = freshDb()
      const ts = nowMinus(1)
      insertFacts(db, { last_busy_at: ts, last_idle_at: ts })
      expect(getWaitState(db)).toBe("busy")
    })

    test("U posterior a I → wait_state NULL (fresco, esperando al agente)", () => {
      const db = freshDb()
      insertFacts(db, {
        last_idle_at: OLD,
        last_user_input_at: nowMinus(5), // U > I → user re-asked
      })
      expect(getWaitState(db)).toBeNull()
    })

    test("reabierta: solo I=now-10s → wait_state idle", () => {
      const db = freshDb()
      insertFacts(db, { last_idle_at: nowMinus(10) })
      expect(getWaitState(db)).toBe("idle")
    })

    test("reabierta: I=now (dentro de gracia) → wait_state busy", () => {
      const db = freshDb()
      insertFacts(db, { last_idle_at: nowMinus(1) })
      expect(getWaitState(db)).toBe("busy")
    })

    test("view exposes self_state column independently", () => {
      const db = freshDb()
      insertFacts(db, { last_busy_at: OLD })
      expect(getSelfState(db)).toBe("busy")
    })
  })

  // ──────────────────────────────────────────────────────────────────────────
  // Phase 03 — session_state view: child override (WITH RECURSIVE)
  // ──────────────────────────────────────────────────────────────────────────

  describe("session_state view — child override (phase 03)", () => {
    test("padre idle + hijo directo busy → padre wait_state=busy (override)", () => {
      const db = freshDb()
      // Parent: I > B (idle espurio)
      insertFacts(db, {
        session_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      // Child: B is most recent (working)
      insertFacts(db, {
        session_id: "child",
        parent_id: "parent",
        last_busy_at: nowMinus(5),
      })
      expect(getWaitState(db, "parent")).toBe("busy")
    })

    test("padre idle + hijo terminado fuera de gracia → padre wait_state=idle", () => {
      const db = freshDb()
      insertFacts(db, {
        session_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      insertFacts(db, {
        session_id: "child",
        parent_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10), // child idle, outside grace
      })
      expect(getWaitState(db, "parent")).toBe("idle")
    })

    test("nieto busy (anidación 2 niveles) → abuelo wait_state=busy (recursivo)", () => {
      const db = freshDb()
      insertFacts(db, {
        session_id: "grandparent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      insertFacts(db, {
        session_id: "parent",
        parent_id: "grandparent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      insertFacts(db, {
        session_id: "child",
        parent_id: "parent",
        last_busy_at: nowMinus(5), // grandchild is busy
      })
      expect(getWaitState(db, "grandparent")).toBe("busy")
    })

    test("hijo con last_busy_at hace 20min → padre NO se vuelve busy (red D5 15min)", () => {
      const db = freshDb()
      insertFacts(db, {
        session_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      insertFacts(db, {
        session_id: "child",
        parent_id: "parent",
        last_busy_at: nowMinus(20 * 60), // 20 minutes ago → outside 15min window
      })
      expect(getWaitState(db, "parent")).toBe("idle") // NOT overridden
    })

    test("hijo en permission → padre wait_state=busy", () => {
      const db = freshDb()
      insertFacts(db, {
        session_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      insertFacts(db, {
        session_id: "child",
        parent_id: "parent",
        last_permission_at: nowMinus(5), // child asking permission
      })
      expect(getWaitState(db, "parent")).toBe("busy")
    })

    test("dos hijos: uno busy + uno idle → padre busy", () => {
      const db = freshDb()
      insertFacts(db, {
        session_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      insertFacts(db, {
        session_id: "child-busy",
        parent_id: "parent",
        last_busy_at: nowMinus(5),
      })
      insertFacts(db, {
        session_id: "child-idle",
        parent_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      expect(getWaitState(db, "parent")).toBe("busy")
    })

    test("hijo busy self_state no se pisa a sí mismo (sigue siendo busy)", () => {
      const db = freshDb()
      insertFacts(db, {
        session_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      insertFacts(db, {
        session_id: "child",
        parent_id: "parent",
        last_busy_at: nowMinus(5),
      })
      // The busy child should still show its own self_state as busy, not be overridden
      expect(getSelfState(db, "child")).toBe("busy")
      expect(getWaitState(db, "child")).toBe("busy")
    })

    test("sesión sin hijos no se ve afectada por child override (regresión phase 02)", () => {
      const db = freshDb()
      insertFacts(db, {
        last_idle_at: nowMinus(10),
        last_busy_at: OLD,
      })
      expect(getWaitState(db)).toBe("idle") // no children → still idle
    })

    test("hijo con I==B mismo segundo (bug real: padre stuck busy) → padre idle tras fix", () => {
      // Reproduce el bug: hijo recibe session.status busy + session.idle en el mismo segundo.
      // datetime('now') con resolución 1s → last_busy_at == last_idle_at.
      // Con I > B (antes): hijo queda en busy_leaves → padre stuck busy 15min.
      // Con I >= B (fix): hijo self_state=idle → no override → padre idle.
      const db = freshDb()
      const sameTs = nowMinus(30) // 30s atrás, bien fuera de gracia
      insertFacts(db, {
        session_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(20), // padre fue idle hace 20s
      })
      insertFacts(db, {
        session_id: "child",
        parent_id: "parent",
        last_busy_at: sameTs,
        last_idle_at: sameTs, // mismo segundo → sin fix, self_state=busy
      })
      // Hijo self_state debe ser idle (no busy)
      expect(getSelfState(db, "child")).toBe("idle")
      // Padre no debe estar en override → wait_state=idle
      expect(getWaitState(db, "parent")).toBe("idle")
    })

    test("hijo con I==B dentro de gracia → padre aún busy (override legítimo durante gracia)", () => {
      // El hijo aún está dentro del grace window → se cuenta como busy → padre busy
      const db = freshDb()
      const recentTs = nowMinus(1) // 1s atrás → dentro de la gracia de 3s
      insertFacts(db, {
        session_id: "parent",
        last_busy_at: OLD,
        last_idle_at: nowMinus(10),
      })
      insertFacts(db, {
        session_id: "child",
        parent_id: "parent",
        last_busy_at: recentTs,
        last_idle_at: recentTs,
      })
      // Hijo dentro de gracia → self_state=busy → padre override busy
      expect(getWaitState(db, "parent")).toBe("busy")
    })
  })

  // ──────────────────────────────────────────────────────────────────────────
  // Original table tests (regression guard)
  // ──────────────────────────────────────────────────────────────────────────

  test("can insert and read back a row with all fact columns null", () => {
    const db = freshDb()
    db.run(
      `INSERT INTO session_status (session_id, project, title, status) VALUES (?, ?, ?, ?)`,
      ["test-sid-1", "/home/user/proj", "Test session", "open"],
    )
    const row = db
      .query("SELECT * FROM session_status WHERE session_id = ?")
      .get("test-sid-1") as {
      session_id: string
      project: string
      title: string
      status: string
      parent_id: string | null
      last_busy_at: string | null
      last_idle_at: string | null
      last_user_input_at: string | null
      last_permission_at: string | null
    }
    expect(row.session_id).toBe("test-sid-1")
    expect(row.project).toBe("/home/user/proj")
    expect(row.status).toBe("open")
    expect(row.parent_id).toBeNull()
    expect(row.last_busy_at).toBeNull()
    expect(row.last_idle_at).toBeNull()
    expect(row.last_user_input_at).toBeNull()
    expect(row.last_permission_at).toBeNull()
  })
})
