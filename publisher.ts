import { readFileSync } from "node:fs"
import { createConnection } from "node:net"
import { join } from "node:path"
import type { Plugin } from "@opencode-ai/plugin"
import { RpcResponseError, UnixReconcilerRpcClient, type ReconcilerRpcClient } from "./bin/lib/rpc"

export const MAX_PUBLISHER_MESSAGE_BYTES = 65_536
export const PUBLISHER_DEADLINES = { connectMs: 100, writeMs: 100 } as const
export const SESSION_METADATA_TIMEOUT_MS = 250
export const STARTUP_METADATA_RETRY_ATTEMPTS = 2
export const STARTUP_METADATA_RETRY_DELAY_MS = 25

export type ProcessIncarnation = { boot_id: string; pid: number; starttime_ticks: number }

export interface PublisherTransport {
  send(line: string, deadlines: typeof PUBLISHER_DEADLINES): Promise<unknown>
}

export type PublisherController = { start(): void; publishEvent(event: unknown): void; stop(): void }

export type SessionMetadataResolver = {
  resolve(sessionId: string, signal: AbortSignal): Promise<unknown>
}
export type MetadataRetryScheduler = (callback: () => void, delayMs: number) => () => void

type SessionCommandClient = {
  tui: {
    showToast(input: { body: { message: string; variant: "success" | "info" | "error" } }): Promise<unknown>
    publish(input: { body: { type: "tui.command.execute"; properties: { command: "app.exit" } } }): Promise<unknown>
  }
  session?: { get(input: { path: { id: string }; signal?: AbortSignal }): Promise<{ data?: unknown }> }
}

type SessionCommandDependencies = { rpc: ReconcilerRpcClient; client: SessionCommandClient; directory: string }

const COMMAND_HANDLED = "__session_tracker_handled__"
const SESSION_COMMANDS = {
  "archive-session": {
    description: "Archive current session",
    status: "closed",
    action: "archive",
    message: "Session archived ✔",
    variant: "success",
  },
  "stash-session": {
    description: "Stash current session",
    status: "stash",
    action: "stash",
    message: "Session stashed 📌",
    variant: "info",
  },
} as const

export function createSessionTrackerHooks(
  publisher: PublisherController,
  commands?: SessionCommandDependencies,
) {
  publisher.start()
  return {
    ...(commands ? {
      config: async (config: any) => {
        if (!config.command) config.command = {}
        for (const [name, command] of Object.entries(SESSION_COMMANDS)) {
          config.command[name] = { template: "", description: command.description }
        }
      },
      "command.execute.before": async (input: { command: string; sessionID: string; arguments: string }, _output?: unknown) => {
        if (!Object.hasOwn(SESSION_COMMANDS, input.command)) return
        const intent = SESSION_COMMANDS[input.command as keyof typeof SESSION_COMMANDS]

        try {
          try {
            await commands.rpc.request("set_status", { session_id: input.sessionID, status: intent.status })
          } catch (error) {
            if (!(error instanceof RpcResponseError) || error.code !== "NOT_FOUND") throw error
            await commands.rpc.request("prepare_launch", { session_id: input.sessionID, cwd: commands.directory })
            await commands.rpc.request("set_status", { session_id: input.sessionID, status: intent.status })
          }
        } catch (error) {
          const detail = error instanceof Error ? error.message : String(error)
          await commands.client.tui.showToast({
            body: { message: `Could not ${intent.action} session: ${detail}`, variant: "error" },
          })
          throw new Error(COMMAND_HANDLED)
        }
        await commands.client.tui.showToast({ body: { message: intent.message, variant: intent.variant } })
        await commands.client.tui.publish({
          body: { type: "tui.command.execute", properties: { command: "app.exit" } },
        })
        throw new Error(COMMAND_HANDLED)
      },
    } : {}),
    event: async ({ event }: { event: unknown }) => { publisher.publishEvent(event) },
    dispose: async () => { publisher.stop() },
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
  createRpcClient?: (socketPath: string) => ReconcilerRpcClient
}

export type SessionTrackerPluginModule = { id: "session-tracker"; server: Plugin }

function startupSessionId(argv: readonly string[]): string | undefined {
  const values: string[] = []
  for (let index = 0; index < argv.length; index++) {
    if (argv[index] === "--") break
    if (argv[index].startsWith("--session=") || argv[index].startsWith("-s=")) return
    if (argv[index] === "--session" || argv[index] === "-s") values.push(argv[++index] ?? "")
  }
  return values.length === 1 && branded(values[0], "ses_") ? values[0] : undefined
}

export function createSessionTrackerPlugin(
  dependencies: SessionTrackerPluginDependencies = {},
): SessionTrackerPluginModule {
  const processId = dependencies.processId ?? process.pid
  const environment = dependencies.environment ?? process.env
  const readProcess = dependencies.readProcess ?? readProcessIncarnation
  const resolveSocket = dependencies.resolveSocket ?? resolvePublisherSocket
  const createTransport = dependencies.createTransport ?? ((socketPath) => new UnixPublisherTransport(socketPath))
  const createPublisher = dependencies.createPublisher ?? createSessionObservationPublisher
  const createRpcClient = dependencies.createRpcClient ?? ((socketPath) => new UnixReconcilerRpcClient({ socketPath }))
  const sessionId = startupSessionId(dependencies.argv ?? process.argv)
  const server: Plugin = async ({ directory, client }) => {
    if (environment.DISABLE_SESSION_TRACKER === "1") return {}
    const opencode = readProcess(processId)
    const kittyPid = Number(environment.KITTY_PID)
    const kitty = Number.isSafeInteger(kittyPid) && kittyPid > 0 ? readProcess(kittyPid) : undefined
    const socket = resolveSocket(environment)
    if (!opencode || !socket) return {}
    return createSessionTrackerHooks(createPublisher({
      cwd: directory,
      profile: environment.OC_PROFILE || "personal",
      identity: { opencode, kitty: kitty ?? null },
      transport: createTransport(socket),
      sessionId,
      metadataResolver: {
        resolve: async (id, signal) => (await client.session.get({ path: { id }, signal })).data,
      },
    }), { rpc: createRpcClient(socket), client, directory })
  }
  return { id: "session-tracker", server }
}

type PublisherKind = "event" | "detach"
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

export type PublisherStats = { attempted: number; dropped: number; transportFailures: number }
export type SessionObservationPublisherOptions = {
  sessionId?: string
  cwd: string
  profile?: string
  identity: { opencode: ProcessIncarnation; kitty: ProcessIncarnation | null }
  transport: PublisherTransport
  randomUuid?: () => string
  queueCapacity?: number
  metadataResolver?: SessionMetadataResolver
  metadataRetryScheduler?: MetadataRetryScheduler
}

export const OPENCODE_1_18_EVENT_NAMES = [
  "session.created", "session.updated", "session.deleted", "session.status", "session.idle",
  "permission.asked", "permission.replied", "question.asked", "question.replied", "question.rejected",
] as const

type EventHint = { name: string; sessionId: string; payload: Record<string, unknown>; requiresMetadata: boolean; startup?: boolean }
type SessionInfo = {
  id: string
  parentID?: string
  title: string
  directory: string
  projectID: string
  version: string
  time: { created: number; updated: number }
}

function eventHint(event: any): EventHint | undefined {
  if (event?.type === "message.updated") {
    const info = event?.properties?.info
    if (!info || typeof info !== "object" || Array.isArray(info) || !branded(info.sessionID, "ses_")) return
    if (info.role === "user") return {
      name: "session.status", sessionId: info.sessionID,
      payload: { sessionID: info.sessionID, status: { type: "busy" } }, requiresMetadata: true,
    }
    if (info.role === "assistant" && Number.isSafeInteger(info.time?.completed)) return {
      name: "session.idle", sessionId: info.sessionID, payload: { sessionID: info.sessionID }, requiresMetadata: true,
    }
    return
  }
  if (!OPENCODE_1_18_EVENT_NAMES.includes(event?.type)) return
  const properties = event?.properties
  const sessionId = stringField(properties?.sessionID ?? properties?.info?.id)
  if (!sessionId || !validEvent(event.type, properties, sessionId)) return
  const payload = (event.type === "session.created" || event.type === "session.updated" || event.type === "session.deleted")
    ? sanitizedSessionPayload(properties)
    : properties
  return sessionId && payload && typeof payload === "object" && !Array.isArray(payload)
    ? { name: event.type, sessionId, payload, requiresMetadata: metadataRole(event.type) === "barrier" }
    : undefined
}

function metadataRole(name: string): "authoritative" | "deleted" | "barrier" {
  if (name === "session.created" || name === "session.updated") return "authoritative"
  if (name === "session.deleted") return "deleted"
  return "barrier"
}

function sanitizedSessionPayload(properties: any): { info: SessionInfo } | undefined {
  const info = sanitizeSessionInfo(properties?.info)
  return info ? { info } : undefined
}

function sanitizeSessionInfo(value: any): SessionInfo | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)
    || !branded(value.id, "ses_")
    || typeof value.title !== "string" || typeof value.directory !== "string"
    || typeof value.projectID !== "string" || typeof value.version !== "string"
    || !Number.isSafeInteger(value.time?.created) || !Number.isSafeInteger(value.time?.updated)
    || (value.parentID !== undefined && typeof value.parentID !== "string" && value.parentID !== null)) return
  return {
    id: value.id,
    ...(typeof value.parentID === "string" ? { parentID: value.parentID } : {}),
    title: value.title,
    directory: value.directory,
    projectID: value.projectID,
    version: value.version,
    time: { created: value.time.created, updated: value.time.updated },
  }
}

function branded(value: unknown, prefix: string): value is string {
  return typeof value === "string" && value.startsWith(prefix) && value.length > prefix.length
}

function stringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === "string")
}

function validEvent(type: string, properties: any, sessionId: string): boolean {
  if (!properties || typeof properties !== "object" || Array.isArray(properties)) return false
  if (type.startsWith("session.")) {
    if (type === "session.created" || type === "session.updated" || type === "session.deleted") {
      return properties.info?.id === sessionId && branded(sessionId, "ses")
    }
    if (properties.sessionID !== sessionId) return false
    if (type === "session.idle") return true
    const status = properties.status
    if (!status || typeof status !== "object") return false
    if (status.type === "busy" || status.type === "idle") return true
    return status.type === "retry"
      && Number.isSafeInteger(status.attempt)
      && typeof status.message === "string"
      && Number.isSafeInteger(status.next)
  }
  if (properties.sessionID !== sessionId) return false
  if (type === "permission.asked") {
    return branded(properties.id, "per") && typeof properties.permission === "string"
      && stringArray(properties.patterns) && properties.metadata && typeof properties.metadata === "object"
      && stringArray(properties.always)
  }
  if (type === "permission.replied") {
    return branded(properties.requestID, "per") && ["once", "always", "reject"].includes(properties.reply)
  }
  if (type === "question.asked") {
    return branded(properties.id, "que") && Array.isArray(properties.questions)
      && properties.questions.every((question: any) => typeof question?.question === "string"
        && typeof question?.header === "string" && Array.isArray(question?.options)
        && question.options.every((option: any) => typeof option?.label === "string" && typeof option?.description === "string"))
  }
  return branded(properties.requestID, "que")
    && (type === "question.rejected" || (Array.isArray(properties.answers) && properties.answers.every(stringArray)))
}

function encode(message: PublisherMessage): string | undefined {
  const line = `${JSON.stringify(message)}\n`
  return new TextEncoder().encode(line).byteLength <= MAX_PUBLISHER_MESSAGE_BYTES ? line : undefined
}

export class SessionObservationPublisher {
  private readonly publisherId: string
  private readonly generation: string
  private readonly queueCapacity: number
  private readonly queue: PublisherMessage[] = []
  // Metadata state is intentionally capped with the publisher queue: hooks can never retain
  // more session IDs or held lifecycle frames than the existing transport backlog permits.
  private readonly metadata = new Map<string, SessionInfo>()
  private readonly metadataInFlight = new Map<string, { controller: AbortController; generation: number }>()
  private readonly metadataGeneration = new Map<string, number>()
  private readonly metadataTasks = new Set<Promise<void>>()
  private readonly metadataRetry = new Map<string, { attempts: number; cancel?: () => void }>()
  private readonly held = new Map<string, EventHint[]>()
  private readonly statsValue: PublisherStats = { attempted: 0, dropped: 0, transportFailures: 0 }
  private nextSequence = 1
  private started = false
  private stopped = false
  private drainTask: Promise<void> | undefined
  private lastSessionId: string | undefined

  constructor(private readonly options: SessionObservationPublisherOptions) {
    const uuid = options.randomUuid ?? (() => crypto.randomUUID())
    this.publisherId = uuid()
    this.generation = uuid()
    this.queueCapacity = options.queueCapacity ?? 128
  }

  start(): void {
    if (this.started || this.stopped) return
    this.started = true
    if (this.options.sessionId) {
      this.lastSessionId = this.options.sessionId
      this.publishHint({
        name: "session.idle", sessionId: this.options.sessionId,
        payload: { sessionID: this.options.sessionId }, requiresMetadata: true, startup: true,
      })
    }
  }

  stop(): void {
    if (!this.started) return
    this.started = false
    this.stopped = true
    this.queue.length = 0
    for (const { controller } of this.metadataInFlight.values()) controller.abort()
    this.metadataInFlight.clear()
    for (const { cancel } of this.metadataRetry.values()) cancel?.()
    this.metadataRetry.clear()
    this.metadataGeneration.clear()
    this.metadataTasks.clear()
    this.metadata.clear()
    this.held.clear()
    if (this.lastSessionId) {
      // Drop queued events immediately. Detach is nonterminal and may follow
      // an already in-flight write naturally.
      this.queue.push(this.message("detach", this.lastSessionId, { reason: "generic_dispose" }))
      this.startDrain()
    }
  }

  publishEvent(event: unknown): void {
    if (!this.started) return
    const hint = eventHint(event)
    if (!hint) return
    this.lastSessionId = hint.sessionId
    if (metadataRole(hint.name) === "authoritative") {
      const info = (hint.payload as { info: SessionInfo }).info
      this.invalidateMetadata(hint.sessionId)
      this.rememberMetadata(info)
      this.enqueueHint(hint)
      this.releaseHeld(hint.sessionId)
      return
    }
    if (metadataRole(hint.name) === "deleted") {
      const info = (hint.payload as { info: SessionInfo }).info
      this.invalidateMetadata(hint.sessionId)
      this.rememberMetadata(info)
      this.enqueueHint(hint)
      this.releaseHeld(hint.sessionId)
      return
    }
    this.publishHint(hint)
  }

  stats(): PublisherStats { return { ...this.statsValue } }

  async flush(): Promise<void> {
    while (this.drainTask || this.metadataTasks.size) {
      await Promise.all([...this.metadataTasks])
      if (this.drainTask) await this.drainTask
    }
  }

  private message(kind: PublisherKind, sessionId: string, payload: Record<string, unknown>): PublisherMessage {
    return {
      v: 1,
      kind,
      request_id: this.options.randomUuid?.() ?? crypto.randomUUID(),
      publisher: { id: this.publisherId, generation: this.generation, seq: this.nextSequence++ },
      opencode: this.options.identity.opencode,
      kitty: this.options.identity.kitty,
      session_id: sessionId,
      profile: this.options.profile ?? "personal",
      cwd: this.options.cwd,
      payload,
    }
  }

  private enqueue(message: PublisherMessage): void {
    if (this.queue.length + (this.drainTask ? 1 : 0) >= this.queueCapacity) {
      this.statsValue.dropped++
      return
    }
    this.queue.push(message)
    this.startDrain()
  }

  private enqueueHint(hint: EventHint): boolean {
    const before = this.statsValue.dropped
    this.enqueue(this.message("event", hint.sessionId, {
      name: hint.name, session_id: hint.sessionId, payload: hint.payload,
    }))
    return this.statsValue.dropped === before
  }

  private publishHint(hint: EventHint): void {
    if (!hint.requiresMetadata || this.metadata.has(hint.sessionId)) {
      this.enqueueHint(hint)
      return
    }
    if (this.heldCount() >= this.queueCapacity) { this.statsValue.dropped++; return }
    const held = this.held.get(hint.sessionId) ?? []
    held.push(hint)
    this.held.set(hint.sessionId, held)
    if (!this.metadataInFlight.has(hint.sessionId) && !this.metadataRetry.has(hint.sessionId)) {
      const task = this.resolveMetadata(hint.sessionId)
      this.metadataTasks.add(task)
      void task.finally(() => this.metadataTasks.delete(task))
    }
  }

  private async resolveMetadata(sessionId: string): Promise<void> {
    const resolver = this.options.metadataResolver
    if (!resolver || this.stopped) { this.held.delete(sessionId); return }
    const controller = new AbortController()
    const generation = this.metadataGeneration.get(sessionId) ?? 0
    this.metadataInFlight.set(sessionId, { controller, generation })
    let timeout: ReturnType<typeof setTimeout> | undefined
    try {
      const result = await Promise.race([
        resolver.resolve(sessionId, controller.signal),
        new Promise<never>((_, reject) => { timeout = setTimeout(() => { controller.abort(); reject(new Error("session metadata timed out")) }, SESSION_METADATA_TIMEOUT_MS) }),
      ])
      const info = sanitizeSessionInfo(result)
      const current = this.metadataInFlight.get(sessionId)
      if (!info || info.id !== sessionId || this.stopped
        || current?.controller !== controller || current.generation !== generation
        || (this.metadataGeneration.get(sessionId) ?? 0) !== generation) return
      this.rememberMetadata(info)
      const metadata = { name: "session.updated", sessionId, payload: { info }, requiresMetadata: false } satisfies EventHint
      if (!this.enqueueHint(metadata)) { this.held.delete(sessionId); return }
      this.releaseHeld(sessionId)
    } catch {
      // Fail closed: a later message notification retries after the in-flight entry clears.
      if (this.held.get(sessionId)?.some((hint) => hint.startup) && this.scheduleStartupRetry(sessionId)) return
      this.held.delete(sessionId)
    } finally {
      if (timeout) clearTimeout(timeout)
      if (this.metadataInFlight.get(sessionId)?.controller === controller) this.metadataInFlight.delete(sessionId)
    }
  }

  private releaseHeld(sessionId: string): void {
    const held = this.held.get(sessionId)
    this.held.delete(sessionId)
    for (const hint of held ?? []) this.enqueueHint(hint)
  }

  private rememberMetadata(info: SessionInfo): void {
    this.metadata.delete(info.id)
    this.metadata.set(info.id, info)
    while (this.metadata.size > this.queueCapacity) {
      const oldest = this.metadata.keys().next().value
      if (oldest === undefined) break
      this.metadata.delete(oldest)
      this.held.delete(oldest)
    }
  }

  private invalidateMetadata(sessionId: string): void {
    this.metadataGeneration.set(sessionId, (this.metadataGeneration.get(sessionId) ?? 0) + 1)
    const inFlight = this.metadataInFlight.get(sessionId)
    if (inFlight) inFlight.controller.abort()
    this.metadataInFlight.delete(sessionId)
    const retry = this.metadataRetry.get(sessionId)
    retry?.cancel?.()
    this.metadataRetry.delete(sessionId)
  }

  private scheduleStartupRetry(sessionId: string): boolean {
    const prior = this.metadataRetry.get(sessionId)
    const attempts = (prior?.attempts ?? 0) + 1
    if (attempts > STARTUP_METADATA_RETRY_ATTEMPTS || this.stopped) {
      this.metadataRetry.delete(sessionId)
      return false
    }
    prior?.cancel?.()
    const schedule = this.options.metadataRetryScheduler
      ?? ((callback, delayMs) => {
        const timer = setTimeout(callback, delayMs)
        return () => clearTimeout(timer)
      })
    const cancel = schedule(() => {
      const retry = this.metadataRetry.get(sessionId)
      if (!retry) return
      retry.cancel = undefined
      if (!this.stopped && this.held.has(sessionId) && !this.metadataInFlight.has(sessionId)) {
        const task = this.resolveMetadata(sessionId)
        this.metadataTasks.add(task)
        void task.finally(() => this.metadataTasks.delete(task))
      }
    }, STARTUP_METADATA_RETRY_DELAY_MS)
    this.metadataRetry.set(sessionId, { attempts, cancel })
    return true
  }

  private heldCount(): number {
    let count = 0
    for (const hints of this.held.values()) count += hints.length
    return count
  }

  private startDrain(): void {
    if (this.drainTask) return
    const task = this.drain()
    this.drainTask = task
    void task.finally(() => {
      if (this.drainTask === task) this.drainTask = undefined
      if (this.queue.length) this.startDrain()
    })
  }

  private async drain(): Promise<void> {
    while (this.queue.length) {
      const message = this.queue.shift()!
      const line = encode(message)
      if (!line) { this.statsValue.dropped++; continue }
      this.statsValue.attempted++
      try { await this.options.transport.send(line, PUBLISHER_DEADLINES) }
      catch { this.statsValue.transportFailures++ }
    }
  }
}

export function createSessionObservationPublisher(options: SessionObservationPublisherOptions): SessionObservationPublisher {
  return new SessionObservationPublisher(options)
}

/** One bounded connect/write attempt. The publisher never reads a daemon reply. */
export class UnixPublisherTransport implements PublisherTransport {
  constructor(private readonly socketPath: string) {}
  send(line: string, deadlines: typeof PUBLISHER_DEADLINES): Promise<void> {
    return new Promise((resolve, reject) => {
      const socket = createConnection({ path: this.socketPath })
      let timeout: ReturnType<typeof setTimeout> | undefined
      let settled = false
      const finish = (error?: Error) => {
        if (settled) return
        settled = true
        if (timeout) clearTimeout(timeout)
        socket.destroy()
        error ? reject(error) : resolve()
      }
      const arm = (milliseconds: number, label: string) => {
        if (timeout) clearTimeout(timeout)
        timeout = setTimeout(() => finish(new Error(`publisher ${label} timed out`)), milliseconds)
      }
      arm(deadlines.connectMs, "connect")
      socket.once("error", finish)
      socket.once("connect", () => {
        arm(deadlines.writeMs, "write")
        socket.write(line, () => finish())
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

export function readProcessIncarnation(pid: number, readFile: (path: string) => string = (path) => readFileSync(path, "utf8")): ProcessIncarnation | undefined {
  try {
    const bootId = readFile("/proc/sys/kernel/random/boot_id").trim()
    const starttime = parseProcStarttime(readFile(`/proc/${pid}/stat`))
    return bootId && starttime ? { boot_id: bootId, pid, starttime_ticks: starttime } : undefined
  } catch { return undefined }
}

function stringField(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined
}
