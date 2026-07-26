import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import {
  createSessionObservationPublisher,
  createSessionTrackerHooks,
  OPENCODE_1_18_EVENT_NAMES,
} from "./publisher"

const identity = {
  opencode: { boot_id: "00000000-0000-4000-8000-000000000001", pid: 101, starttime_ticks: 11 },
  kitty: null,
}

function publisherFor(sent: any[], send: (line: string) => Promise<unknown> = async () => undefined, queueCapacity?: number) {
  return createSessionObservationPublisher({
    cwd: "/project", identity, queueCapacity,
    transport: { send: async (line) => { sent.push(JSON.parse(line)); return send(line) } },
  })
}

describe("fire-and-forget publisher", () => {
  test("returns from the hook while transport is still pending", async () => {
    const sent: any[] = []
    let release!: () => void
    const pending = new Promise<void>((resolve) => { release = resolve })
    const publisher = publisherFor(sent, async () => pending)
    const hooks = createSessionTrackerHooks(publisher)
    const started = Date.now()
    await hooks.event!({ event: { type: "session.status", properties: { sessionID: "ses_first", status: { type: "busy" } } } } as any)
    expect(Date.now() - started).toBeLessThan(100)
    expect(sent[0].kind).toBe("event")
    release()
    await publisher.flush()
  })

  test("sends the first event directly with identity, raw payload, and sequence one", async () => {
    const sent: any[] = []
    const publisher = publisherFor(sent)
    publisher.start()
    publisher.publishEvent({ type: "permission.replied", properties: { sessionID: "ses_one", requestID: "per_one", reply: "reject" } })
    await publisher.flush()
    expect(sent).toHaveLength(1)
    expect(sent[0]).toMatchObject({ kind: "event", session_id: "ses_one", publisher: { seq: 1 } })
    expect(sent[0].payload).toEqual({
      name: "permission.replied", session_id: "ses_one",
      payload: { sessionID: "ses_one", requestID: "per_one", reply: "reject" },
    })
  })

  test("drops a failed event once and continues with later events and sequence gaps", async () => {
    const sent: any[] = []
    let attempts = 0
    const publisher = publisherFor(sent, async () => { attempts++; if (attempts === 1) throw new Error("offline") })
    publisher.start()
    publisher.publishEvent({ type: "session.status", properties: { sessionID: "ses_drop", status: { type: "busy" } } })
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_drop" } })
    await publisher.flush()
    expect(attempts).toBe(2)
    expect(sent.map((message) => message.publisher.seq)).toEqual([1, 2])
    expect(publisher.stats()).toEqual({ attempted: 2, dropped: 0, transportFailures: 1 })
  })

  test("drops on a full queue without blocking", async () => {
    const sent: any[] = []
    let release!: () => void
    const pending = new Promise<void>((resolve) => { release = resolve })
    const publisher = publisherFor(sent, async () => pending, 1)
    publisher.start()
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_queue" } })
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_queue" } })
    expect(publisher.stats().dropped).toBe(1)
    release()
    await publisher.flush()
  })

  test("does exactly one nonterminal detach attempt and ignores events after stop", async () => {
    const sent: any[] = []
    const publisher = publisherFor(sent)
    publisher.start()
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_stop" } })
    await publisher.flush()
    publisher.stop()
    publisher.stop()
    await publisher.flush()
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_stop" } })
    await publisher.flush()
    expect(sent.map((message) => message.kind)).toEqual(["event", "detach"])
    expect(sent[1].payload).toEqual({ reason: "generic_dispose" })
  })

  test("drops queued events immediately on stop while allowing only the in-flight write to finish", async () => {
    const sent: any[] = []
    let release!: () => void
    const pending = new Promise<void>((resolve) => { release = resolve })
    const publisher = publisherFor(sent, async () => pending, 2)
    publisher.start()
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_shutdown" } })
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_shutdown" } })
    const started = Date.now()
    publisher.stop()
    expect(Date.now() - started).toBeLessThan(100)
    release()
    await publisher.flush()
    expect(sent.map((message) => message.kind)).toEqual(["event", "detach"])
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_shutdown" } })
    await publisher.flush()
    expect(sent).toHaveLength(2)
  })

  test("detach remains a one-attempt lossy notification", async () => {
    const sent: any[] = []
    let attempts = 0
    const publisher = publisherFor(sent, async () => { attempts++; throw new Error("offline") })
    publisher.start()
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_lossy_detach" } })
    await publisher.flush()

    publisher.stop()
    await publisher.flush()

    expect(attempts).toBe(2)
    expect(sent.map((message) => message.kind)).toEqual(["event", "detach"])
    expect(publisher.stats().transportFailures).toBe(2)
  })

  test("encodes the shared protocol-v1 detach golden frame", async () => {
    const sent: any[] = []
    const uuids = [
      "550e8400-e29b-41d4-a716-446655440001",
      "550e8400-e29b-41d4-a716-446655440002",
      "550e8400-e29b-41d4-a716-446655440003",
      "550e8400-e29b-41d4-a716-446655440004",
    ]
    const publisher = createSessionObservationPublisher({
      cwd: "/project",
      profile: "personal",
      identity: {
        opencode: { boot_id: "550e8400-e29b-41d4-a716-446655440005", pid: 10, starttime_ticks: 100 },
        kitty: { boot_id: "550e8400-e29b-41d4-a716-446655440005", pid: 20, starttime_ticks: 200 },
      },
      randomUuid: () => uuids.shift()!,
      transport: { send: async (line) => { sent.push(JSON.parse(line)) } },
    })
    publisher.start()
    publisher.publishEvent({ type: "session.idle", properties: { sessionID: "ses_golden" } })
    await publisher.flush()
    publisher.stop()
    await publisher.flush()

    const golden = JSON.parse(readFileSync(new URL("./tests/fixtures/detach-v1.ndjson", import.meta.url), "utf8"))
    expect(sent[1]).toEqual(golden)
  })

  test("preserves the exact ten-event source-backed matrix", async () => {
    const sent: any[] = []
    const publisher = publisherFor(sent)
    publisher.start()
    for (const type of OPENCODE_1_18_EVENT_NAMES) {
      const properties = type.startsWith("session.")
        ? type === "session.created" || type === "session.updated" || type === "session.deleted"
          ? { info: { id: "ses_matrix", projectID: "p", directory: "/project", title: "t", version: "1", time: { created: 1, updated: 2 } } }
          : { sessionID: "ses_matrix", ...(type === "session.status" ? { status: { type: "busy" } } : {}) }
        : type === "permission.asked"
          ? { id: "per_matrix", sessionID: "ses_matrix", permission: "file.read", patterns: [], metadata: {}, always: [] }
          : type === "permission.replied"
            ? { sessionID: "ses_matrix", requestID: "per_matrix", reply: "once" }
            : type === "question.asked"
              ? { id: "que_matrix", sessionID: "ses_matrix", questions: [] }
              : { sessionID: "ses_matrix", requestID: "que_matrix", ...(type === "question.replied" ? { answers: [] } : {}) }
      publisher.publishEvent({ type, properties })
    }
    await publisher.flush()
    expect(sent.map((message) => message.payload.name)).toEqual([...OPENCODE_1_18_EVENT_NAMES])
    expect(sent.map((message) => message.publisher.seq)).toEqual([...Array(10)].map((_, index) => index + 1))
  })
})

describe("hook lifecycle", () => {
  test("does not await the publisher transport", async () => {
    const events: unknown[] = []
    const hooks = createSessionTrackerHooks({ start: () => events.push("start"), publishEvent: (event) => events.push(event), stop: () => events.push("stop") })
    const event = { type: "session.idle", properties: { sessionID: "ses_hook" } }
    await hooks.event!({ event } as any)
    await hooks.dispose!()
    expect(events).toEqual(["start", event, "stop"])
  })
})

describe("session intent commands", () => {
  function commandHarness(request: (operation: string, args: Record<string, unknown>) => Promise<unknown> = async () => ({})) {
    const events: unknown[] = []
    const publisher = { start: () => {}, publishEvent: () => {}, stop: () => {} }
    const hooks = createSessionTrackerHooks(publisher, {
      rpc: { request: async <T>(operation: string, args: Record<string, unknown>) => await request(operation, args) as T },
      client: {
        tui: {
          showToast: async (input: unknown) => { events.push(["toast", input]) },
          publish: async (input: unknown) => { events.push(["publish", input]) },
        },
      },
    })
    return { hooks, events }
  }

  test("registers archive-session and stash-session", async () => {
    const { hooks } = commandHarness()
    const config: any = {}
    await hooks.config!(config)
    expect(config.command).toMatchObject({
      "archive-session": { template: "", description: "Archive current session" },
      "stash-session": { template: "", description: "Stash current session" },
    })
  })

  test.each([
    ["archive-session", "closed", "Session archived ✔", "success"],
    ["stash-session", "stash", "Session stashed 📌", "info"],
  ])("handles %s through reconciler RPC before exiting", async (command, status, message, variant) => {
    const requests: unknown[] = []
    const { hooks, events } = commandHarness(async (operation, args) => { requests.push([operation, args]); return {} })

    try {
      await hooks["command.execute.before"]!({ command, sessionID: "ses_exact", arguments: "" }, { parts: [] })
      throw new Error("expected command sentinel")
    } catch (error) {
      expect((error as Error).message).toBe("__session_tracker_handled__")
    }

    expect(requests).toEqual([["set_status", { session_id: "ses_exact", status }]])
    expect(events).toEqual([
      ["toast", { body: { message, variant } }],
      ["publish", { body: { type: "tui.command.execute", properties: { command: "app.exit" } } }],
    ])
  })

  test("reports an RPC failure and leaves the TUI open", async () => {
    const { hooks, events } = commandHarness(async () => { throw new Error("daemon offline") })

    try {
      await hooks["command.execute.before"]!({ command: "archive-session", sessionID: "ses_exact", arguments: "" }, { parts: [] })
      throw new Error("expected command sentinel")
    } catch (error) {
      expect((error as Error).message).toBe("__session_tracker_handled__")
    }

    expect(events).toEqual([
      ["toast", { body: { message: "Could not archive session: daemon offline", variant: "error" } }],
    ])
  })

  test("ignores unrelated commands including inherited object property names", async () => {
    const requests: unknown[] = []
    const { hooks, events } = commandHarness(async (operation, args) => { requests.push([operation, args]); return {} })

    await hooks["command.execute.before"]!({ command: "constructor", sessionID: "ses_exact", arguments: "" }, { parts: [] })

    expect(requests).toEqual([])
    expect(events).toEqual([])
  })
})
