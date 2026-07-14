import { describe, expect, test } from "bun:test"
import {
  buildInventoryPayload,
  createSessionTrackerPlugin,
  createSessionObservationPublisher,
  createSessionTrackerHooks,
} from "./publisher"

type PluginFactory = (input: unknown, options?: unknown) => unknown | Promise<unknown>

function readV1Server(value: unknown): PluginFactory | undefined {
  if (!value || typeof value !== "object") return
  const plugin = value as { id?: unknown; server?: unknown }
  if (typeof plugin.id !== "string" || typeof plugin.server !== "function") return
  return plugin.server as PluginFactory
}

async function discoverAndInvokePluginEntry(
  load: () => Promise<Record<string, unknown>>,
  input: unknown,
): Promise<{ exportNames: string[]; hooks: unknown[] }> {
  const entry = await load()
  const server = readV1Server(entry.default)
  if (!server) throw new TypeError("Plugin has no valid V1 default export")
  return {
    exportNames: Object.keys(entry),
    hooks: [await server(input)],
  }
}

describe("C1 — auto-discovered plugin entry", () => {
  test("exports only the default V1 factory module while keeping the hook helper testable elsewhere", async () => {
    const entry = await import("./plugin")

    expect(Object.keys(entry).sort()).toEqual(["default"])
    expect(Object.keys(entry.default).sort()).toEqual(["id", "server"])
    expect(entry.default.id).toBe("session-tracker")
    expect(typeof entry.default.server).toBe("function")
    expect(typeof createSessionTrackerHooks).toBe("function")
  })

  test("detects the V1 default first and ignores named exports", async () => {
    const productionEntry = await import("./plugin")
    expect(Object.keys(productionEntry).sort()).toEqual(["default"])
    expect(Object.keys(productionEntry.default).sort()).toEqual(["id", "server"])
    expect(productionEntry.default.id).toBe("session-tracker")
    expect(typeof productionEntry.default.server).toBe("function")

    const realEntry = await import("./plugin")
    const published: unknown[] = []
    let created: unknown
    const entry = createSessionTrackerPlugin({
      processId: 101,
      environment: { OC_PROFILE: "test" },
      argv: ["bun", "plugin.ts", "--session=ses-injected"],
      readProcess: (pid) => ({
        boot_id: "00000000-0000-4000-8000-000000000001",
        pid,
        starttime_ticks: pid * 10,
      }),
      resolveSocket: () => "/tmp/reconciler.sock",
      createTransport: () => ({ send: async () => ({ ok: true }) }),
      createPublisher: (options) => {
        created = options
        return {
          start: () => published.push("started"),
          publishEvent: (event) => published.push(event),
          stop: () => published.push("stopped"),
        }
      },
    })

    const discovered = await discoverAndInvokePluginEntry(
      async () => ({
        default: entry,
        namedLegacyExport: async () => {
          throw new Error("named legacy export must not execute")
        },
      }),
      { client: { fake: true }, directory: "/workspace" },
    )

    expect(Object.keys(realEntry).sort()).toEqual(["default"])
    expect(discovered.exportNames).toEqual(["default", "namedLegacyExport"])
    expect(discovered.hooks).toHaveLength(1)
    expect(created).toMatchObject({
      sessionId: "ses-injected",
      cwd: "/workspace",
      profile: "test",
      identity: {
        opencode: { pid: 101, starttime_ticks: 1_010 },
        kitty: null,
      },
    })
    expect(published).toEqual(["started"])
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
    const retryTimers: Array<{ callback: () => void; milliseconds: number }> = []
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
      timer: {
        setInterval: () => undefined,
        clearInterval: () => {},
        setTimeout: (callback: () => void, milliseconds: number) => {
          retryTimers.push({ callback, milliseconds })
          return callback
        },
        clearTimeout: () => {},
      },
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
      "hello", "inventory", "event",
    ])
    expect(sent.map((message) => message.publisher.seq)).toEqual([1, 2, 3])
    expect(retryTimers[0]?.milliseconds).toBeGreaterThanOrEqual(1_000)
    retryTimers.shift()!.callback()
    await publisher.flush()
    expect(sent.map((message) => message.kind)).toEqual([
      "hello", "inventory", "event", "hello", "inventory",
    ])
    expect(sent.map((message) => message.publisher.seq)).toEqual([1, 2, 3, 4, 5])
    expect(publisher.stats()).toMatchObject({
      accepted: 4,
      rejected: 0,
      pending: 0,
      retries: 1,
      dropped: 0,
      transportFailures: 1,
      inventoryFailures: 0,
    })
  })

  test("reconnects the same publisher after the daemon socket reappears", async () => {
    const sent: any[] = []
    const retryTimers: Array<{ callback: () => void; milliseconds: number }> = []
    let intervalCallback: (() => void) | undefined
    let daemonAvailable = true
    const publisher = createSessionObservationPublisher({
      client: {
        session: {
          list: async () => ({ data: [{ id: "ses-root" }] }),
          status: async () => ({ data: { "ses-root": { type: "idle" } } }),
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
      timer: {
        setInterval: (callback: () => void) => {
          intervalCallback = callback
          return callback
        },
        clearInterval: () => {},
        setTimeout: (callback: () => void, milliseconds: number) => {
          retryTimers.push({ callback, milliseconds })
          return callback
        },
        clearTimeout: () => {},
      },
      transport: {
        send: async (line: string) => {
          if (!daemonAvailable) throw new Error("daemon unavailable")
          sent.push(JSON.parse(line))
          return { ok: true }
        },
      },
    })

    publisher.start()
    await publisher.flush()
    daemonAvailable = false
    intervalCallback!()
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual(["hello", "inventory"])
    expect(retryTimers).toHaveLength(1)
    expect(retryTimers[0]?.milliseconds).toBeGreaterThanOrEqual(1_000)

    daemonAvailable = true
    retryTimers.shift()!.callback()
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual([
      "hello", "inventory", "hello", "inventory",
    ])
    expect(sent.filter((message) => message.kind === "hello")).toHaveLength(2)
    expect(sent.filter((message) => message.kind === "inventory")).toHaveLength(2)
    expect(publisher.stats().transportFailures).toBe(1)
  })

  test("keeps a reconnect hello ahead of an inventory already collecting during outage", async () => {
    const sent: any[] = []
    const retryTimers: Array<{ callback: () => void; milliseconds: number }> = []
    let intervalCallback: (() => void) | undefined
    let daemonAvailable = true
    let inventoryBlocked = false
    let releaseInventory!: () => void
    const inventoryGate = new Promise<void>((resolve) => { releaseInventory = resolve })
    const publisher = createSessionObservationPublisher({
      client: {
        session: {
          list: async () => {
            if (inventoryBlocked) await inventoryGate
            return { data: [{ id: "ses-root" }] }
          },
          status: async () => ({ data: { "ses-root": { type: "idle" } } }),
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
      timer: {
        setInterval: (callback: () => void) => {
          intervalCallback = callback
          return callback
        },
        clearInterval: () => {},
        setTimeout: (callback: () => void, milliseconds: number) => {
          retryTimers.push({ callback, milliseconds })
          return callback
        },
        clearTimeout: () => {},
      },
      transport: {
        send: async (line: string) => {
          if (!daemonAvailable) throw new Error("daemon unavailable")
          sent.push(JSON.parse(line))
          return { ok: true }
        },
      },
    })

    publisher.start()
    await publisher.flush()
    inventoryBlocked = true
    daemonAvailable = false
    intervalCallback!()
    publisher.publishEvent({
      type: "session.status",
      properties: { sessionID: "ses-root", status: { type: "busy" } },
    })
    await Promise.resolve()
    releaseInventory()
    await publisher.flush()

    daemonAvailable = true
    retryTimers.shift()!.callback()
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual([
      "hello", "inventory", "hello", "inventory",
    ])
    expect(publisher.stats().transportFailures).toBe(1)
  })

  test("defers stale validation inventories without rehello spin and succeeds after liveness release", async () => {
    const sent: any[] = []
    const retryTimers: Array<{ callback: () => void; milliseconds: number }> = []
    let livenessReleased = false
    const publisher = createSessionObservationPublisher({
      client: {
        session: {
          list: async () => ({ data: [{ id: "ses-root" }] }),
          status: async () => ({ data: { "ses-root": { type: "idle" } } }),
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
      timer: {
        setInterval: () => undefined,
        clearInterval: () => {},
        setTimeout: (callback: () => void, milliseconds: number) => {
          retryTimers.push({ callback, milliseconds })
          return callback
        },
        clearTimeout: () => {},
      },
      transport: {
        send: async (line: string) => {
          const message = JSON.parse(line)
          sent.push(message)
          if (message.kind === "inventory" && !livenessReleased) {
            return { ok: false, error: { code: "STALE_SOURCE" } }
          }
          return { ok: true }
        },
      },
    })

    publisher.start()
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual(["hello", "inventory"])
    expect(retryTimers[0]?.milliseconds).toBeGreaterThanOrEqual(1_000)
    expect(publisher.stats()).toMatchObject({
      accepted: 1,
      rejected: 1,
      pending: 1,
      retries: 1,
    })

    retryTimers.shift()!.callback()
    await publisher.flush()
    expect(sent.map((message) => message.kind)).toEqual(["hello", "inventory", "inventory"])
    expect(retryTimers[0]?.milliseconds).toBeGreaterThanOrEqual(1_000)
    expect(publisher.stats().pending).toBe(1)

    livenessReleased = true
    retryTimers.shift()!.callback()
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual([
      "hello", "inventory", "inventory", "inventory",
    ])
    expect(sent.filter((message) => message.kind === "hello")).toHaveLength(1)
    expect(publisher.stats()).toMatchObject({
      accepted: 2,
      rejected: 2,
      pending: 0,
      retries: 2,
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

  for (const event of [
    { type: "session.created", properties: { sessionID: "ses-new" } },
    { type: "session.updated", properties: { sessionID: "ses-new" } },
    { type: "session.deleted", properties: { sessionID: "ses-new" } },
    { type: "session.status", properties: { sessionID: "ses-new", status: { type: "idle" } } },
    { type: "session.idle", properties: { sessionID: "ses-new" } },
    { type: "permission.asked", properties: { sessionID: "ses-new" } },
    { type: "permission.replied", properties: { sessionID: "ses-new" } },
    { type: "permission.v2.asked", properties: { sessionID: "ses-new" } },
    { type: "permission.v2.replied", properties: { sessionID: "ses-new" } },
    { type: "question.asked", properties: { sessionID: "ses-new" } },
    { type: "question.replied", properties: { sessionID: "ses-new" } },
    { type: "question.rejected", properties: { sessionID: "ses-new" } },
    { type: "question.v2.asked", properties: { sessionID: "ses-new" } },
    { type: "question.v2.replied", properties: { sessionID: "ses-new" } },
    { type: "question.v2.rejected", properties: { sessionID: "ses-new" } },
  ]) {
    test(`binds a new session from its first ${event.type} event`, async () => {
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
        sessionId: undefined,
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
      publisher.publishEvent(event)
      await publisher.flush()

      expect(sent.map((message) => message.kind)).toEqual(["hello", "inventory", "event"])
      expect(sent.map((message) => message.session_id)).toEqual(["ses-new", "ses-new", "ses-new"])
      expect(sent[2].payload).toEqual({
        name: event.type,
        session_id: "ses-new",
        payload: event.properties,
      })
    })
  }
})

describe("N6 — OpenCode hook boundary", () => {
  test("forwards the raw relevant event type and properties in the event envelope", async () => {
    const sent: any[] = []
    const publisher = createSessionObservationPublisher({
      client: {
        session: { list: async () => ({ data: [] }), status: async () => ({ data: {} }), messages: async () => ({ data: [] }) },
        permission: { list: async () => ({ data: [] }) },
        question: { list: async () => ({ data: [] }) },
      },
      sessionId: "ses-raw",
      cwd: "/project",
      identity: {
        opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 },
        kitty: null,
      },
      timer: { setInterval: () => undefined, clearInterval: () => {} },
      transport: { send: async (line: string) => { sent.push(JSON.parse(line)); return { ok: true } } },
    })

    publisher.start()
    publisher.publishEvent({
      type: "question.v2.rejected",
      properties: { sessionID: "ses-raw", requestID: "req-1", answer: { choice: "no" } },
    })
    await publisher.flush()

    expect(sent.at(-1).payload).toEqual({
      name: "question.v2.rejected",
      session_id: "ses-raw",
      payload: { sessionID: "ses-raw", requestID: "req-1", answer: { choice: "no" } },
    })
  })

  test("starts a publisher once and delegates event and disposal hooks without awaiting transport", async () => {
    const published: unknown[] = []
    let stopCalls = 0
    const hooks = createSessionTrackerHooks({
      start: () => published.push("started"),
      publishEvent: (event: unknown) => published.push(event),
      stop: () => { stopCalls++ },
    })
    const event = { type: "session.updated", properties: { info: { id: "ses-root" } } }

    await hooks.event!({ event } as any)
    await hooks.dispose!()

    expect(published).toEqual(["started", event])
    expect(stopCalls).toBe(1)
  })
})
