import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import {
  createSessionObservationPublisher,
  createSessionTrackerPlugin,
  createSessionTrackerHooks,
  OPENCODE_1_18_EVENT_NAMES,
} from "./publisher"
import { RpcResponseError } from "./bin/lib/rpc"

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

async function pluginFor(argv: readonly string[], sent: any[], send: (line: string) => Promise<unknown> = async () => undefined) {
  let publisher!: ReturnType<typeof createSessionObservationPublisher>
  const plugin = createSessionTrackerPlugin({
    argv, processId: 101, environment: {},
    readProcess: () => identity.opencode,
    resolveSocket: () => "/tmp/test.sock",
    createTransport: () => ({ send: async (line) => { sent.push(JSON.parse(line)); return send(line) } }),
    createPublisher: (options) => (publisher = createSessionObservationPublisher(options)),
    createRpcClient: () => ({ request: async <T>() => ({}) as T }),
  })
  const hooks = await plugin.server({ directory: "/project", client: { tui: {} } } as any)
  return { hooks: hooks as any, publisher }
}

describe("fire-and-forget publisher", () => {
  test.each(["ses_startup", "ses_with_underscore", "ses_with-hyphen"])("publishes one synthetic idle event for known session %s", async (sessionId) => {
    const sent: any[] = []
    const { publisher } = await pluginFor(["opencode", "--session", sessionId], sent)
    await publisher.flush()
    expect(sent).toHaveLength(1)
    expect(sent[0]).toMatchObject({ v: 1, kind: "event", session_id: sessionId, publisher: { seq: 1 } })
    expect(sent[0].payload).toEqual({ name: "session.idle", session_id: sessionId, payload: { sessionID: sessionId } })
  })

  test("publishes one synthetic idle event for the short session flag", async () => {
    const sent: any[] = []
    const { publisher } = await pluginFor(["opencode", "-s", "ses_short"], sent)
    await publisher.flush()
    expect(sent.map(({ session_id }) => session_id)).toEqual(["ses_short"])
  })

  test.each(["--session", "-s"])("ignores %s after the option delimiter", async (flag) => {
    const sent: any[] = []
    const { publisher } = await pluginFor(["opencode", "--", "runtime", flag, "ses_passthrough"], sent)
    await publisher.flush()
    expect(sent).toHaveLength(0)
  })

  test("publishes nothing at startup without a known session", async () => {
    const sent: any[] = []
    const { publisher } = await pluginFor(["opencode"], sent)
    await publisher.flush()
    expect(sent).toHaveLength(0)
  })

  test("publishes once across repeated starts and detaches without later events", async () => {
    const sent: any[] = []
    const { publisher } = await pluginFor(["opencode", "--session", "ses_once"], sent)
    publisher.start()
    publisher.stop()
    await publisher.flush()
    expect(sent.map(({ kind, publisher }) => [kind, publisher.seq])).toEqual([["event", 1], ["detach", 2]])
  })

  test("starts nonblocking with one lossy transport attempt", async () => {
    const sent: any[] = []
    let attempts = 0
    let release!: () => void
    const pending = new Promise<void>((resolve) => { release = resolve })
    const started = Date.now()
    const { publisher } = await pluginFor(["opencode", "--session", "ses_pending"], sent, async () => { attempts++; return pending })
    expect(Date.now() - started).toBeLessThan(100)
    expect(attempts).toBe(1)
    release()
    await publisher.flush()
  })

  test.each([
    ["missing", ["opencode", "--session"]],
    ["non-session", ["opencode", "--session", "project"]],
    ["malformed", ["opencode", "--session", "   "]],
    ["ambiguous", ["opencode", "--session", "ses_one", "--session", "ses_two"]],
    ["missing short", ["opencode", "-s"]],
    ["mixed alias ambiguity", ["opencode", "-s", "ses_one", "--session", "ses_two"]],
    ["short equals form", ["opencode", "-s=ses_unsupported"]],
  ])("publishes nothing for %s session argv", async (_name, argv) => {
    const sent: any[] = []
    const { publisher } = await pluginFor(argv, sent)
    await publisher.flush()
    expect(sent).toHaveLength(0)
  })

  test("continues startup sequence for later events and dispose detach", async () => {
    const sent: any[] = []
    const { hooks, publisher } = await pluginFor(["opencode", "--session", "ses_flow"], sent)
    await publisher.flush()
    await hooks.event!({ event: { type: "session.status", properties: { sessionID: "ses_flow", status: { type: "busy" } } } } as any)
    await publisher.flush()
    await hooks.dispose!()
    await publisher.flush()
    expect(sent.map(({ kind, session_id, publisher }) => [kind, session_id, publisher.seq])).toEqual([["event", "ses_flow", 1], ["event", "ses_flow", 2], ["detach", "ses_flow", 3]])
  })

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

  test("turns a user message update into one sanitized busy event", async () => {
    const sent: any[] = []
    const publisher = publisherFor(sent)
    publisher.start()
    publisher.publishEvent({
      type: "message.updated",
      properties: { info: { sessionID: "ses_new", role: "user", id: "msg_secret" }, content: "secret" },
    })
    await publisher.flush()
    expect(sent).toHaveLength(1)
    expect(sent[0].payload).toEqual({
      name: "session.status", session_id: "ses_new",
      payload: { sessionID: "ses_new", status: { type: "busy" } },
    })
    expect(JSON.stringify(sent[0])).not.toContain("secret")
  })

  test("turns only completed assistant message updates into idle events", async () => {
    const sent: any[] = []
    const publisher = publisherFor(sent)
    publisher.start()
    for (const info of [
      { sessionID: "ses_new", role: "assistant", time: { completed: 123 } },
      { sessionID: "ses_new", role: "assistant", time: {} },
      { sessionID: "ses_new", role: "assistant", time: { completed: Infinity } },
      { sessionID: "bad", role: "assistant", time: { completed: 123 } },
      { sessionID: "ses_new", role: "system", time: { completed: 123 } },
      null,
    ]) publisher.publishEvent({ type: "message.updated", properties: { info } })
    publisher.publishEvent({ type: "message.part.updated", properties: { info: { sessionID: "ses_new", role: "user" } } })
    await publisher.flush()
    expect(sent).toHaveLength(1)
    expect(sent[0].payload).toEqual({
      name: "session.idle", session_id: "ses_new", payload: { sessionID: "ses_new" },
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
    publisher.start()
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
  test("disables all hooks and initialization when DISABLE_SESSION_TRACKER is 1", async () => {
    const effects: string[] = []
    const plugin = createSessionTrackerPlugin({
      processId: 101,
      environment: { DISABLE_SESSION_TRACKER: "1" },
      readProcess: () => { effects.push("read process"); return identity.opencode },
      resolveSocket: () => { effects.push("resolve socket"); return "/tmp/test.sock" },
      createTransport: () => { effects.push("create transport"); return { send: async () => {} } },
      createPublisher: () => { effects.push("create publisher"); return { start: () => {}, publishEvent: () => {}, stop: () => {} } },
      createRpcClient: () => { effects.push("create RPC client"); return { request: async <T>() => ({}) as T } },
    })

    const hooks = await plugin.server({ directory: "/project", client: { tui: {} } } as any)

    expect(hooks).toEqual({})
    expect(effects).toEqual([])
  })

  test("initializes hooks when DISABLE_SESSION_TRACKER is not enabled", async () => {
    const effects: string[] = []
    const plugin = createSessionTrackerPlugin({
      processId: 101,
      environment: {},
      readProcess: () => { effects.push("read process"); return identity.opencode },
      resolveSocket: () => { effects.push("resolve socket"); return "/tmp/test.sock" },
      createTransport: () => { effects.push("create transport"); return { send: async () => {} } },
      createPublisher: () => { effects.push("create publisher"); return { start: () => effects.push("start publisher"), publishEvent: () => {}, stop: () => {} } },
      createRpcClient: () => { effects.push("create RPC client"); return { request: async <T>() => ({}) as T } },
    })

    const hooks = await plugin.server({ directory: "/project", client: { tui: {} } } as any)

    expect(hooks).toHaveProperty("event")
    expect(effects).toEqual(["read process", "resolve socket", "create transport", "create publisher", "create RPC client", "start publisher"])
  })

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
      directory: "/project",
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

  test.each([
    ["archive-session", "closed"],
    ["stash-session", "stash"],
  ])("creates a missing %s intent before retrying status once", async (command, status) => {
    const requests: unknown[] = []
    let first = true
    const { hooks, events } = commandHarness(async (operation, args) => {
      requests.push([operation, args])
      if (first) { first = false; throw new RpcResponseError("NOT_FOUND", "missing") }
      return {}
    })
    try {
      await hooks["command.execute.before"]!({ command, sessionID: "ses_new", arguments: "" }, { parts: [] })
    } catch (error) {
      expect((error as Error).message).toBe("__session_tracker_handled__")
    }
    expect(requests).toEqual([
      ["set_status", { session_id: "ses_new", status }],
      ["prepare_launch", { session_id: "ses_new", cwd: "/project" }],
      ["set_status", { session_id: "ses_new", status }],
    ])
    expect(events.at(-1)).toEqual(["publish", { body: { type: "tui.command.execute", properties: { command: "app.exit" } } }])
  })

  test("does not prepare an intent for non-NOT_FOUND RPC errors", async () => {
    const requests: unknown[] = []
    const { hooks, events } = commandHarness(async (operation, args) => {
      requests.push([operation, args])
      throw new RpcResponseError("PRIORITY_CONFLICT", "priority conflict")
    })
    try {
      await hooks["command.execute.before"]!({ command: "archive-session", sessionID: "ses_new", arguments: "" }, {})
    } catch (error) {
      expect((error as Error).message).toBe("__session_tracker_handled__")
    }
    expect(requests).toEqual([["set_status", { session_id: "ses_new", status: "closed" }]])
    expect(events).toEqual([["toast", { body: { message: "Could not archive session: priority conflict", variant: "error" } }]])
  })

  test("surfaces one failed fallback retry without looping", async () => {
    const requests: unknown[] = []
    const { hooks, events } = commandHarness(async (operation, args) => {
      requests.push([operation, args])
      if (requests.length === 1) throw new RpcResponseError("NOT_FOUND", "missing")
      if (requests.length === 3) throw new RpcResponseError("NOT_FOUND", "still missing")
      return {}
    })
    try {
      await hooks["command.execute.before"]!({ command: "stash-session", sessionID: "ses_new", arguments: "" }, {})
    } catch (error) {
      expect((error as Error).message).toBe("__session_tracker_handled__")
    }
    expect(requests.map((request: any) => request[0])).toEqual(["set_status", "prepare_launch", "set_status"])
    expect(events).toEqual([["toast", { body: { message: "Could not stash session: still missing", variant: "error" } }]])
  })

  test("ignores unrelated commands including inherited object property names", async () => {
    const requests: unknown[] = []
    const { hooks, events } = commandHarness(async (operation, args) => { requests.push([operation, args]); return {} })

    await hooks["command.execute.before"]!({ command: "constructor", sessionID: "ses_exact", arguments: "" }, { parts: [] })

    expect(requests).toEqual([])
    expect(events).toEqual([])
  })
})
