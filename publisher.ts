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

export type InventoryStatus = "idle" | "busy" | "retry" | "other"

export type InventorySession = {
  id: string
  parent_id: string | null
  status: InventoryStatus
  title?: string
  project?: string
  cwd?: string
  branch?: string
  cost?: number
}

export type InventoryPayload = {
  sessions: InventorySession[]
  pending_permissions: string[]
  pending_questions: string[]
}

type ApiResponse<T> = { data?: T } | T

export type OpenCodeInventoryClient = {
  session: {
    list(): Promise<ApiResponse<unknown[]>>
    status(): Promise<ApiResponse<Record<string, unknown>>>
    messages(input: { path: { id: string } }): Promise<ApiResponse<unknown[]>>
  }
  permission: { list(): Promise<ApiResponse<unknown[]>> }
  question: { list(): Promise<ApiResponse<unknown[]>> }
}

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
  setInterval(callback: () => void, milliseconds: number): unknown
  clearInterval(handle: unknown): void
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

function currentSessionId(
  environment: Record<string, string | undefined>,
  argv: readonly string[],
): string | undefined {
  if (environment.OPENCODE_SESSION_ID) return environment.OPENCODE_SESSION_ID
  for (let index = 0; index < argv.length; index++) {
    const argument = argv[index]!
    if (argument.startsWith("--session=")) return argument.slice("--session=".length) || undefined
    if (argument === "--session" || argument === "-s") return argv[index + 1]
  }
  return undefined
}

/** Builds the default-only V1 entry module without exposing test seams from plugin.ts. */
export function createSessionTrackerPlugin(
  dependencies: SessionTrackerPluginDependencies = {},
): SessionTrackerPluginModule {
  const processId = dependencies.processId ?? process.pid
  const environment = dependencies.environment ?? process.env
  const argv = dependencies.argv ?? process.argv
  const readProcess = dependencies.readProcess ?? readProcessIncarnation
  const resolveSocket = dependencies.resolveSocket ?? resolvePublisherSocket
  const createTransport = dependencies.createTransport ?? ((socketPath) => new UnixPublisherTransport(socketPath))
  const createPublisher = dependencies.createPublisher ?? createSessionObservationPublisher

  const server: Plugin = async ({ client, directory }) => {
    const opencode = readProcess(processId)
    const kittyPid = Number(environment.KITTY_PID)
    const kitty = Number.isSafeInteger(kittyPid) && kittyPid > 0
      ? readProcess(kittyPid)
      : undefined
    const socket = resolveSocket(environment)
    if (!opencode || !socket) return {}

    return createSessionTrackerHooks(createPublisher({
      client: client as any,
      sessionId: currentSessionId(environment, argv),
      cwd: directory,
      profile: environment.OC_PROFILE || "personal",
      identity: { opencode, kitty: kitty ?? null },
      transport: createTransport(socket),
    }))
  }

  return { id: "session-tracker", server }
}

type PublisherKind = "hello" | "event" | "inventory" | "goodbye"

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
  inventoryFailures: number
}

export type SessionObservationPublisherOptions = {
  client: OpenCodeInventoryClient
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
  setInterval: (callback, milliseconds) => setInterval(callback, milliseconds),
  clearInterval: (handle) => clearInterval(handle as ReturnType<typeof setInterval>),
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
 * Keeps OpenCode hooks outside the transport path. Events are hints and can be
 * dropped; inventories are coalesced because they are the semantic authority.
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
    inventoryFailures: 0,
  }
  private nextSequence = 2
  private interval: unknown
  private started = false
  private inventoryRequested = false
  private inventoryTask: Promise<void> | undefined
  private drainTask: Promise<void> | undefined
  private reconnectInventorySequence: number | undefined
  private retryPending = false
  private recoveryActive = false
  private publisherActive = false
  private retryTimer: unknown
  private retryKind: RetryKind | undefined
  private retryDue = false
  private retryAttempt = 0
  private pendingValidation = false
  private initialInventoryPending = false
  private readonly heldEvents: PublisherMessage[] = []

  constructor(private readonly options: SessionObservationPublisherOptions) {
    const randomUuid = options.randomUuid ?? (() => crypto.randomUUID())
    this.publisherId = randomUuid()
    this.generation = randomUuid()
    this.timer = options.timer ?? realTimer
    this.queueCapacity = options.queueCapacity ?? 128
    this.sessionId = options.sessionId
    if (this.sessionId) this.hello = this.message("hello", {})
  }

  start(): void {
    if (this.started) return
    this.started = true
    if (this.hello) {
      this.initialInventoryPending = true
      this.enqueue(this.hello)
      this.requestInventory()
    }
    this.interval = this.timer.setInterval(() => this.requestInventory(), 2_000)
  }

  stop(): void {
    if (!this.started) return
    this.started = false
    this.timer.clearInterval(this.interval)
    if (this.retryTimer !== undefined) {
      this.timer.clearTimeout?.(this.retryTimer)
      this.retryTimer = undefined
    }
    if (!this.hello) return
    this.enqueue(this.message("goodbye", { disable_restore: true }))
  }

  publishEvent(event: unknown): void {
    const hint = eventHint(event)
    if (!hint) return
    if (!this.hello) this.activate(hint.sessionId)
    const message = this.message("event", {
      name: hint.name,
      session_id: hint.sessionId,
      payload: hint.payload,
    })
    if (this.initialInventoryPending || this.pendingValidation || this.retryPending) {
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
      const tasks = [this.inventoryTask, this.drainTask].filter(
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
    if (message.kind === "inventory") {
      const existing = this.queue.findIndex((item) => item.kind === "inventory")
      if (existing >= 0) this.queue.splice(existing, 1)
    }
    if (this.queue.length >= this.queueCapacity) {
      const event = this.queue.findIndex((item) => item.kind === "event")
      if (event < 0) {
        this.statsValue.dropped++
        return
      }
      this.queue.splice(event, 1)
      this.statsValue.dropped++
    }
    if (message.kind === "inventory" && this.reconnectInventorySequence !== undefined) {
      const firstEvent = this.queue.findIndex((item) => item.kind === "event")
      this.queue.splice(firstEvent < 0 ? this.queue.length : firstEvent, 0, message)
      this.reconnectInventorySequence = undefined
    } else {
      this.queue.push(message)
    }
    this.startDrain()
  }

  private requestInventory(reconnect = false, fromRecovery = false): void {
    if (!this.hello) return
    if (this.recoveryActive && !fromRecovery) {
      if (!this.retryDue) return
      this.beginRecovery()
      return
    }
    if (this.pendingValidation && !this.retryDue) return
    this.retryDue = false
    if (reconnect && this.reconnectInventorySequence === undefined) {
      this.reconnectInventorySequence = this.takeSequence()
    }
    this.inventoryRequested = true
    if (this.inventoryTask) return
    const task = this.collectInventories()
    this.inventoryTask = task
    void task.finally(() => {
      if (this.inventoryTask !== task) return
      this.inventoryTask = undefined
      if (this.inventoryRequested) this.requestInventory()
    })
  }

  private async collectInventories(): Promise<void> {
    while (this.inventoryRequested) {
      this.inventoryRequested = false
      try {
        const payload = await buildInventoryPayload(this.options.client, this.options.cwd)
        if (this.recoveryActive && this.retryPending) continue
        const sequence = this.reconnectInventorySequence
        this.enqueue(this.message("inventory", payload, sequence))
      } catch {
        this.statsValue.inventoryFailures++
      }
    }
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
          if (
            reply.error?.code === "STALE_SOURCE"
            && message.kind === "inventory"
            && !this.publisherActive
            && !this.recoveryActive
          ) {
            this.deferPendingValidation()
            continue
          }
          if (reply.error?.code === "STALE_SOURCE") this.recover(message)
          continue
        }
        this.statsValue.accepted++
        if (message.kind === "hello") this.publisherActive = false
        if (message.kind === "inventory") this.finishInventory()
        if (reply.data?.inventory_requested === true) this.requestInventory()
      } catch {
        this.statsValue.transportFailures++
        this.recover(message)
        return
      }
    }
  }

  private recover(message: PublisherMessage): void {
    if (message.kind === "goodbye") return
    this.recoveryActive = true
    this.publisherActive = false
    this.pendingValidation = false
    this.statsValue.pending = 0
    this.retryPending = true
    const goodbyes = this.queue.filter((item) => item.kind === "goodbye")
    this.queue.length = 0
    this.queue.push(...goodbyes)
    this.scheduleRetry("recovery")
  }

  private activate(sessionId: string): void {
    this.sessionId = sessionId
    this.hello = this.message("hello", {})
    this.initialInventoryPending = true
    this.enqueue(this.hello)
    this.requestInventory(true)
  }

  private finishInventory(): void {
    this.publisherActive = true
    this.recoveryActive = false
    this.pendingValidation = false
    this.statsValue.pending = 0
    this.retryAttempt = 0
    this.retryKind = undefined
    this.retryDue = false
    this.initialInventoryPending = false
    const held = this.heldEvents.splice(0)
    for (const event of held) this.enqueue(event)
  }

  private deferPendingValidation(): void {
    this.pendingValidation = true
    this.statsValue.pending = 1
    this.scheduleRetry("validation")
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
      if (kind === "validation") {
        this.requestInventory()
      } else {
        this.beginRecovery()
      }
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
    this.initialInventoryPending = true
    this.enqueue(this.hello = this.message("hello", {}))
    this.requestInventory(true, true)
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

function responseData<T>(response: ApiResponse<T>): T {
  if (response && typeof response === "object" && "data" in response) {
    return (response as { data?: T }).data as T
  }
  return response as T
}

function stringField(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined
}

function sessionId(value: unknown): string | undefined {
  if (!value || typeof value !== "object") return undefined
  return stringField((value as { id?: unknown }).id)
}

function pendingSessionIds(value: unknown[]): string[] {
  return value.flatMap((item) => {
    if (!item || typeof item !== "object") return []
    const id = stringField((item as { sessionID?: unknown }).sessionID)
    return id ? [id] : []
  })
}

export function sumAssistantCost(messages: unknown[]): number {
  return messages.reduce<number>((total, message) => {
    if (!message || typeof message !== "object") return total
    const info = (message as { info?: unknown }).info
    if (!info || typeof info !== "object" || (info as { role?: unknown }).role !== "assistant") {
      return total
    }
    const cost = (info as { cost?: unknown }).cost
    return typeof cost === "number" && Number.isFinite(cost) && cost >= 0 ? total + cost : total
  }, 0)
}

function statusFor(value: unknown): InventoryStatus {
  const type = value && typeof value === "object" ? (value as { type?: unknown }).type : undefined
  return type === "idle" || type === "busy" || type === "retry" ? type : "other"
}

async function refreshedCost(client: OpenCodeInventoryClient, id: string): Promise<number | undefined> {
  try {
    return sumAssistantCost(responseData<unknown[]>(await client.session.messages({ path: { id } })) ?? [])
  } catch {
    return undefined
  }
}

/**
 * Reads the OpenCode APIs into one complete semantic inventory. The caller owns
 * publication; an individual message lookup failure intentionally omits cost so
 * the daemon preserves its previous display value instead of treating it as zero.
 */
export async function buildInventoryPayload(
  client: OpenCodeInventoryClient,
  fallbackCwd: string,
): Promise<InventoryPayload> {
  const [listed, statuses, permissions, questions] = await Promise.all([
    client.session.list(),
    client.session.status(),
    client.permission.list(),
    client.question.list(),
  ])
  const sessions = responseData(listed) ?? []
  const statusBySession = responseData(statuses) ?? {}
  const pendingPermissions = pendingSessionIds(responseData(permissions) ?? [])
  const pendingQuestions = pendingSessionIds(responseData(questions) ?? [])

  return {
    sessions: (await Promise.all(sessions.map(async (session) => {
      const id = sessionId(session)
      if (!id || !session || typeof session !== "object") return undefined
      const info = session as {
        parentID?: unknown
        directory?: unknown
        project?: unknown
        cwd?: unknown
        title?: unknown
        branch?: unknown
      }
      const cwd = stringField(info.cwd) ?? stringField(info.directory) ?? fallbackCwd
      const cost = await refreshedCost(client, id)
      return {
        id,
        parent_id: stringField(info.parentID) ?? null,
        status: statusFor(statusBySession[id]),
        ...(stringField(info.title) ? { title: stringField(info.title) } : {}),
        ...(stringField(info.project) ?? stringField(info.directory)
          ? { project: stringField(info.project) ?? stringField(info.directory) }
          : {}),
        ...(cwd ? { cwd } : {}),
        ...(stringField(info.branch) ? { branch: stringField(info.branch) } : {}),
        ...(cost === undefined ? {} : { cost }),
      }
    }))).filter((session): session is InventorySession => session !== undefined),
    pending_permissions: pendingPermissions,
    pending_questions: pendingQuestions,
  }
}
