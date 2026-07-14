import { describe, expect, test } from "bun:test"
import {
  buildInventoryPayload,
  createSessionObservationPublisher,
  createSessionTrackerHooks,
} from "./publisher"

describe("C1 — auto-discovered plugin entry", () => {
  test("exports only the default V1 factory module while keeping the hook helper testable elsewhere", async () => {
    const entry = await import("./plugin")

    expect(Object.keys(entry).sort()).toEqual(["default"])
    expect(Object.keys(entry.default).sort()).toEqual(["id", "server"])
    expect(entry.default.id).toBe("session-tracker")
    expect(typeof entry.default.server).toBe("function")
    expect(typeof createSessionTrackerHooks).toBe("function")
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
      timer: { setInterval: () => undefined, clearInterval: () => {} },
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
      "hello", "inventory", "event", "hello", "inventory",
    ])
    expect(sent.map((message) => message.publisher.seq)).toEqual([1, 2, 3, 4, 5])
    expect(publisher.stats()).toEqual({
      dropped: 0,
      rejected: 0,
      transportFailures: 1,
      inventoryFailures: 0,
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

  test("binds a new session from its first event before publishing its inventory", async () => {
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
      sessionId: undefined as any,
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
    publisher.publishEvent({ type: "session.created", properties: { info: { id: "ses-new" } } })
    await publisher.flush()

    expect(sent.map((message) => message.kind)).toEqual(["hello", "inventory", "event"])
    expect(sent.map((message) => message.session_id)).toEqual(["ses-new", "ses-new", "ses-new"])
  })
})

describe("N6 — OpenCode hook boundary", () => {
  test("starts a publisher once and delegates event and disposal hooks without awaiting transport", async () => {
    const published: unknown[] = []
    let stopped = false
    const hooks = createSessionTrackerHooks({
      start: () => published.push("started"),
      publishEvent: (event: unknown) => published.push(event),
      stop: () => { stopped = true },
    })
    const event = { type: "session.updated", properties: { info: { id: "ses-root" } } }

    await hooks.event!({ event } as any)
    await hooks.dispose!()

    expect(published).toEqual(["started", event])
    expect(stopped).toBe(true)
  })
})
