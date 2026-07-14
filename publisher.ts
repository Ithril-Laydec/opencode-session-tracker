import { readFileSync } from "node:fs"
import { createConnection } from "node:net"
import { join } from "node:path"
import type { Plugin } from "@opencode-ai/plugin"

export const MAX_PUBLISHER_MESSAGE_BYTES = 65_536
export const PUBLISHER_DEADLINES = {
  connectMs: 100,
  writeMs: 100,
  replyMs: 150,
} as const

export type ProcessIncarnation = {
  boot_id: string
  pid: number
  starttime_ticks: number
}

export type PublisherReply = {
  ok: boolean
  data?: Record<string, unknown>
  error?: { code?: string }
}

export interface PublisherTransport {
  send(line: string, deadlines: typeof PUBLISHER_DEADLINES): Promise<PublisherReply>
}

export interface PublisherTimer {
  [key: string]: unknown
  setTimeout?(callback: () => void, milliseconds: number): unknown
  clearTimeout?(handle: unknown): void
}

export type PublisherController = {
  start(): void
  publishEvent(event: unknown): void
  stop(): void
}

export function createSessionTrackerHooks(publisher: PublisherController) {
  publisher.start()
  return {
    event: async ({ event }: { event: unknown }) => {
      publisher.publishEvent(event)
    },
    dispose: async () => {
      publisher.stop()
    },
  }
}

export type SessionTrackerPluginDependencies = {
  processId?: number
  environment?: Record<string, string | undefined>
  argv?: readonly string[]
  readProcess?: (pid: number) => ProcessIncarnation | undefined
  resolveSocket?: (environment: Record<string, string | undefined>) => string | undefined
  createTransport?: (socketPath: string) => PublisherTransport
  createPublisher?: (options: SessionObservationPublisherOptions) => PublisherController
}

export type SessionTrackerPluginModule = {
  id: "session-tracker"
  server: Plugin
}

/** Builds the default-only V1 entry module without exposing test seams from plugin.ts. */
export function createSessionTrackerPlugin(
  dependencies: SessionTrackerPluginDependencies = {},
): SessionTrackerPluginModule {
  const processId = dependencies.processId ?? process.pid
  const environment = dependencies.environment ?? process.env
  const readProcess = dependencies.readProcess ?? readProcessIncarnation
  const resolveSocket = dependencies.resolveSocket ?? resolvePublisherSocket
  const createTransport = dependencies.createTransport ?? ((socketPath) => new UnixPublisherTransport(socketPath))
  const createPublisher = dependencies.createPublisher ?? createSessionObservationPublisher

  const server: Plugin = async ({ directory }) => {
    const opencode = readProcess(processId)
    const kittyPid = Number(environment.KITTY_PID)
    const kitty = Number.isSafeInteger(kittyPid) && kittyPid > 0
      ? readProcess(kittyPid)
      : undefined
    const socket = resolveSocket(environment)
    if (!opencode || !socket) return {}

    return createSessionTrackerHooks(createPublisher({
      cwd: directory,
      profile: environment.OC_PROFILE || "personal",
      identity: { opencode, kitty: kitty ?? null },
      transport: createTransport(socket),
    }))
  }

  return { id: "session-tracker", server }
}

type PublisherKind = "hello" | "event" | "goodbye"

type PublisherMessage = {
  v: 1
  kind: PublisherKind
  request_id: string
  publisher: { id: string; generation: string; seq: number }
  opencode: ProcessIncarnation
  kitty: ProcessIncarnation | null
  session_id: string
  profile: string
  cwd: string
  payload: Record<string, unknown>
}

export type PublisherStats = {
  accepted: number
  dropped: number
  rejected: number
  pending: number
  retries: number
  transportFailures: number
}

export type SessionObservationPublisherOptions = {
  client?: unknown
  sessionId?: string
  cwd: string
  profile?: string
  identity: { opencode: ProcessIncarnation; kitty: ProcessIncarnation | null }
  transport: PublisherTransport
  timer?: PublisherTimer
  randomUuid?: () => string
  queueCapacity?: number
}

const realTimer: PublisherTimer = {
  setTimeout: (callback, milliseconds) => setTimeout(callback, milliseconds),
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
}

function eventHint(event: any): { name: string; sessionId: string; payload: unknown } | undefined {
  const eventNames: Record<string, string> = {
    "session.status": "session.status",
    "session.idle": "session.idle",
    "session.created": "session.created",
    "session.updated": "session.updated",
    "session.deleted": "session.deleted",
    "permission.asked": "permission.asked",
    "permission.replied": "permission.replied",
    "permission.v2.asked": "permission.v2.asked",
    "permission.v2.replied": "permission.v2.replied",
    "question.asked": "question.asked",
    "question.replied": "question.replied",
    "question.rejected": "question.rejected",
    "question.v2.asked": "question.v2.asked",
    "question.v2.replied": "question.v2.replied",
    "question.v2.rejected": "question.v2.rejected",
  }
  const name = eventNames[event?.type]
  const sessionId = stringField(
    event?.properties?.sessionID
      ?? event?.properties?.info?.sessionID
      ?? event?.properties?.info?.id,
  )
  return name && sessionId ? { name, sessionId, payload: event?.properties ?? {} } : undefined
}

function encode(message: PublisherMessage): string | undefined {
  const line = `${JSON.stringify(message)}\n`
  return new TextEncoder().encode(line).byteLength <= MAX_PUBLISHER_MESSAGE_BYTES ? line : undefined
}

const RETRY_BACKOFF_MILLISECONDS = [1_000, 2_000, 5_000, 60_000] as const
type RetryKind = "validation" | "recovery"

/**
 * Keeps OpenCode hooks outside the transport path. Raw events are bounded
 * best-effort observations; the daemon owns all semantic interpretation.
 */
export class SessionObservationPublisher {
  private readonly publisherId: string
  private readonly generation: string
  private readonly timer: PublisherTimer
  private readonly queueCapacity: number
  private hello: PublisherMessage | undefined
  private sessionId: string | undefined
  private readonly queue: PublisherMessage[] = []
  private readonly statsValue: PublisherStats = {
    accepted: 0,
    dropped: 0,
    rejected: 0,
    pending: 0,
    retries: 0,
    transportFailures: 0,
  }
  private nextSequence = 2
  private started = false
  private drainTask: Promise<void> | undefined
  private retryPending = false
  private retryTimer: unknown
  private retryKind: RetryKind | undefined
  private retryDue = false
  private retryAttempt = 0
  private readonly heldEvents: PublisherMessage[] = []

  constructor(private readonly options: SessionObservationPublisherOptions) {
    const randomUuid = options.randomUuid ?? (() => crypto.randomUUID())
    this.publisherId = randomUuid()
    this.generation = randomUuid()
    this.timer = options.timer ?? realTimer
    this.queueCapacity = options.queueCapacity ?? 128
  }

  start(): void {
    if (this.started) return
    this.started = true
  }

  stop(): void {
    if (!this.started) return
    this.started = false
    if (this.retryTimer !== undefined) {
      this.timer.clearTimeout?.(this.retryTimer)
      this.retryTimer = undefined
    }
    if (!this.hello) return
    this.enqueue(this.message("goodbye", { disable_restore: true }))
  }

  publishEvent(event: unknown): void {
    if (!this.started) return
    const hint = eventHint(event)
    if (!hint) return
    if (!this.hello) this.activate(hint.sessionId)
    const message = this.message("event", {
      name: hint.name,
      session_id: hint.sessionId,
      payload: hint.payload,
    })
    if (this.retryPending) {
      if (this.heldEvents.length === this.queueCapacity) this.statsValue.dropped++
      else this.heldEvents.push(message)
      return
    }
    this.enqueue(message)
  }

  stats(): PublisherStats {
    return { ...this.statsValue }
  }

  async flush(): Promise<void> {
    for (;;) {
      const tasks = [this.drainTask].filter(
        (task): task is Promise<void> => task !== undefined,
      )
      if (tasks.length === 0) return
      await Promise.all(tasks)
    }
  }

  private message(kind: PublisherKind, payload: Record<string, unknown>, sequence = this.takeSequence()): PublisherMessage {
    return {
      v: 1,
      kind,
      request_id: this.options.randomUuid?.() ?? crypto.randomUUID(),
      publisher: { id: this.publisherId, generation: this.generation, seq: sequence },
      opencode: this.options.identity.opencode,
      kitty: this.options.identity.kitty,
      session_id: this.sessionId!,
      profile: this.options.profile ?? "personal",
      cwd: this.options.cwd,
      payload,
    }
  }

  private takeSequence(): number {
    const sequence = this.nextSequence - 1
    this.nextSequence++
    return sequence
  }

  private enqueue(message: PublisherMessage): void {
    if (this.queue.length >= this.queueCapacity) {
      const event = this.queue.findIndex((item) => item.kind === "event")
      if (event < 0) {
        this.statsValue.dropped++
        return
      }
      this.queue.splice(event, 1)
      this.statsValue.dropped++
    }
    this.queue.push(message)
    this.startDrain()
  }

  private startDrain(): void {
    if (this.drainTask) return
    const task = this.drain()
    this.drainTask = task
    void task.finally(() => {
      if (this.drainTask === task) this.drainTask = undefined
      if (this.queue.length > 0 && !this.retryPending) this.startDrain()
    })
  }

  private async drain(): Promise<void> {
    while (this.queue.length > 0) {
      const message = this.queue.shift()!
      const line = encode(message)
      if (!line) {
        this.statsValue.dropped++
        continue
      }
      try {
        const reply = await this.options.transport.send(line, PUBLISHER_DEADLINES)
        if (!reply.ok) {
          this.statsValue.rejected++
          this.recover(message)
          continue
        }
        this.statsValue.accepted++
      } catch {
        this.statsValue.transportFailures++
        this.recover(message)
        return
      }
    }
  }

  private recover(message: PublisherMessage): void {
    if (message.kind === "goodbye") return
    this.statsValue.pending = 0
    this.retryPending = true
    for (const queued of this.queue) {
      if (queued.kind === "event" && this.heldEvents.length < this.queueCapacity) this.heldEvents.push(queued)
    }
    this.queue.length = 0
    this.scheduleRetry("recovery")
  }

  private activate(sessionId: string): void {
    this.sessionId = sessionId
    this.hello = this.message("hello", {})
    this.enqueue(this.hello)
  }

  private scheduleRetry(kind: RetryKind): void {
    if (this.retryTimer !== undefined || (this.retryKind === kind && this.retryDue)) return
    this.retryKind = kind
    const delay = RETRY_BACKOFF_MILLISECONDS[
      Math.min(this.retryAttempt, RETRY_BACKOFF_MILLISECONDS.length - 1)
    ]!
    this.retryAttempt++
    this.statsValue.retries++
    const callback = () => {
      this.retryTimer = undefined
      this.retryDue = true
      this.beginRecovery()
    }
    if (this.timer.setTimeout) {
      this.retryTimer = this.timer.setTimeout(callback, delay)
    } else {
      this.retryDue = true
    }
  }

  private beginRecovery(): void {
    this.retryPending = false
    this.retryDue = false
    this.enqueue(this.hello = this.message("hello", {}))
    for (const event of this.heldEvents.splice(0)) this.enqueue(event)
  }
}

export function createSessionObservationPublisher(
  options: SessionObservationPublisherOptions,
): SessionObservationPublisher {
  return new SessionObservationPublisher(options)
}

/** A short-lived node:net client for the existing N4 NDJSON protocol. */
export class UnixPublisherTransport implements PublisherTransport {
  constructor(private readonly socketPath: string) {}

  send(line: string, deadlines: typeof PUBLISHER_DEADLINES): Promise<PublisherReply> {
    return new Promise((resolve, reject) => {
      const socket = createConnection({ path: this.socketPath })
      let timeout: ReturnType<typeof setTimeout> | undefined
      let settled = false
      let received = ""
      const finish = (error?: Error, reply?: PublisherReply) => {
        if (settled) return
        settled = true
        if (timeout) clearTimeout(timeout)
        socket.destroy()
        if (error) reject(error)
        else resolve(reply ?? { ok: false })
      }
      const arm = (milliseconds: number, label: string) => {
        if (timeout) clearTimeout(timeout)
        timeout = setTimeout(() => finish(new Error(`publisher ${label} timed out`)), milliseconds)
      }
      arm(deadlines.connectMs, "connect")
      socket.once("error", (error) => finish(error))
      socket.once("connect", () => {
        arm(deadlines.writeMs, "write")
        socket.write(line, () => {
          arm(deadlines.replyMs, "reply")
          socket.on("data", (chunk: Buffer) => {
            received += chunk.toString()
            if (Buffer.byteLength(received) > MAX_PUBLISHER_MESSAGE_BYTES) {
              finish(new Error("publisher reply exceeds the protocol limit"))
              return
            }
            const newline = received.indexOf("\n")
            if (newline < 0) return
            try {
              finish(undefined, JSON.parse(received.slice(0, newline)) as PublisherReply)
            } catch {
              finish(new Error("publisher reply is not valid JSON"))
            }
          })
        })
      })
    })
  }
}

export function resolvePublisherSocket(environment: Record<string, string | undefined>): string | undefined {
  const runtime = environment.SESSION_RECONCILER_RUNTIME_DIR
    ?? (environment.XDG_RUNTIME_DIR ? join(environment.XDG_RUNTIME_DIR, "opencode-session-reconciler") : undefined)
  return runtime ? join(runtime, "reconciler.sock") : undefined
}

export function parseProcStarttime(stat: string): number | undefined {
  const closingParenthesis = stat.lastIndexOf(")")
  if (closingParenthesis < 0) return undefined
  const starttime = Number(stat.slice(closingParenthesis + 1).trim().split(/\s+/)[19])
  return Number.isSafeInteger(starttime) && starttime > 0 ? starttime : undefined
}

export function readProcessIncarnation(
  pid: number,
  readFile: (path: string) => string = (path) => readFileSync(path, "utf8"),
): ProcessIncarnation | undefined {
  try {
    const bootId = readFile("/proc/sys/kernel/random/boot_id").trim()
    const starttime = parseProcStarttime(readFile(`/proc/${pid}/stat`))
    return bootId && starttime ? { boot_id: bootId, pid, starttime_ticks: starttime } : undefined
  } catch {
    return undefined
  }
}

function stringField(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined
}
