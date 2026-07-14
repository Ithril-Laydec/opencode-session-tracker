import { describe, expect, test } from "bun:test"
import {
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

describe("N6 — OpenCode hook boundary", () => {
  test("forwards the raw relevant event type and properties in the event envelope", async () => {
    const sent: any[] = []
    const publisher = createSessionObservationPublisher({
      client: {},
      sessionId: "ses-raw",
      cwd: "/project",
      identity: {
        opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 },
        kitty: null,
      },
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

describe("E2 — event-only publisher", () => {
  const publisherFor = (sent: any[], client: unknown = {}, data: Record<string, unknown> = {}, send: (line: string) => Promise<any> = async (line) => ({ ok: true, data }), timer?: any, queueCapacity?: number) => createSessionObservationPublisher({
    client, cwd: "/project", identity: { opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 }, kitty: null },
    timer, queueCapacity, transport: { send: async (line: string, _deadlines: unknown) => { sent.push(JSON.parse(line)); return send(line) } },
  })

  test("stays dormant until the first relevant event and never queries OpenCode state", async () => {
    const sent: any[] = []; let sdkCalls = 0; const client = new Proxy({}, { get: () => async () => { sdkCalls++; return {} } })
    const publisher = publisherFor(sent, client, { inventory_requested: true })

    publisher.start(); await publisher.flush(); expect(sent).toEqual([])

    publisher.publishEvent({ type: "session.status", properties: { sessionID: "ses-first", status: { type: "busy" } } })
    publisher.publishEvent({ type: "permission.v2.replied", properties: { sessionID: "ses-first", requestID: "req-1" } })
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual(["hello", "event", "event"]); expect(sent.map((message) => message.publisher.seq)).toEqual([1, 2, 3])
    expect(sent[2].payload).toEqual({ name: "permission.v2.replied", session_id: "ses-first", payload: { sessionID: "ses-first", requestID: "req-1" } })
    expect(sdkCalls).toBe(0)
  })

  test("bounds raw delivery while the daemon is unavailable or backpressured", async () => {
    const sent: any[] = []; let release!: () => void; let retry!: () => void
    const stalled = new Promise<void>((resolve) => { release = resolve })
    const publisher = publisherFor(sent, {}, {}, async () => { await stalled; throw new Error("offline") }, { setTimeout: (callback: () => void) => { retry = callback; return callback } }, 2)
    publisher.start(); publisher.publishEvent({ type: "session.status", properties: { sessionID: "ses-bound" } }); await Promise.resolve()
    for (let index = 0; index < 5; index++) publisher.publishEvent({ type: "session.updated", properties: { sessionID: "ses-bound", index } })
    expect(publisher.stats().dropped).toBeGreaterThan(0); release(); await publisher.flush(); expect(typeof retry).toBe("function")
  })

  test("reconnects with hello and resumes raw events without semantic resync", async () => {
    const sent: any[] = []; let failed = true; let retry!: () => void
    const publisher = publisherFor(sent, {}, {}, async (line) => { if (JSON.parse(line).kind === "event" && failed) { failed = false; throw new Error("offline") } return { ok: true } }, { setTimeout: (callback: () => void) => { retry = callback; return callback } })
    publisher.start(); publisher.publishEvent({ type: "session.created", properties: { sessionID: "ses-reconnect" } }); await publisher.flush()
    publisher.publishEvent({ type: "session.status", properties: { sessionID: "ses-reconnect" } }); retry(); await publisher.flush()
    expect(sent.map((message) => message.kind)).toEqual(["hello", "event", "hello", "event"])
  })

  test("sends one clean goodbye and ignores events after shutdown", async () => {
    const sent: any[] = []; const publisher = publisherFor(sent)
    publisher.start(); publisher.publishEvent({ type: "session.status", properties: { sessionID: "ses-stop" } }); await publisher.flush(); publisher.stop(); await publisher.flush()
    publisher.publishEvent({ type: "session.updated", properties: { sessionID: "ses-stop" } }); await publisher.flush()
    expect(sent.map((message) => message.kind)).toEqual(["hello", "event", "goodbye"])
  })
})
