import { createConnection } from "node:net"
import { join } from "node:path"

export type RpcSessionStatus = "open" | "closed" | "reopen" | "stash"

export type RpcEffectiveState = "permission" | "question" | "idle" | "busy" | "unknown" | null

export interface RpcSessionRow {
  session_id: string
  project: string
  cwd: string
  title: string
  branch: string | null
  cost: number
  status: RpcSessionStatus
  priority: number
  profile: string
  created_at_unix_ms: number
  updated_at_unix_ms: number
  effective_state: RpcEffectiveState
  workspace: number | null
}

export interface ReconcilerRpcClient {
  request<T>(operation: string, args: Record<string, unknown>): Promise<T>
}

export type VariableCollectionOperation =
  | "list"
  | "match_prefix"
  | "list_priority"
  | "restore_candidates"
  | "active_kitty_targets"

export interface RpcRestoreCandidate {
  session_id: string
  cwd: string
  profile: string
  title: string
  preferred_restore_workspace: number | null
  preferred_restore_monitor: string | null
}

export interface RpcActiveKittyTarget {
  boot_id: string
  pid: number
  starttime_ticks: number
}

export class DaemonUnavailableError extends Error {
  constructor() {
    super("reconciler daemon unavailable")
    this.name = "DaemonUnavailableError"
  }
}

export class RpcResponseError extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message)
    this.name = "RpcResponseError"
  }
}

/** A client-side paging failure with an actionable daemon contract diagnostic. */
export class PagingClientError extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message)
    this.name = "PagingClientError"
  }
}

export const RPC_DEADLINE_MS = 2_000
export const PAGE_REQUEST_LIMIT = 250
const MAX_RPC_LINE_BYTES = 65_536
const PAGING_V1_OPERATIONS = [
  "list_page",
  "match_prefix_page",
  "list_priority_page",
  "restore_candidates_page",
  "active_kitty_targets_page",
] as const
const PAGE_OPERATION: Record<VariableCollectionOperation, string> = {
  list: "list_page",
  match_prefix: "match_prefix_page",
  list_priority: "list_priority_page",
  restore_candidates: "restore_candidates_page",
  active_kitty_targets: "active_kitty_targets_page",
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

/** Returns true only for the exact pagination contract published by the daemon. */
export function hasExactPagingV1Capability(status: unknown): boolean {
  if (!isRecord(status) || !isRecord(status.capabilities) || !isRecord(status.capabilities.paging_v1)) {
    return false
  }
  const paging = status.capabilities.paging_v1
  const keys = Object.keys(paging).sort()
  if (keys.length !== 4 || keys.join("\u0000") !== "default_limit\u0000max_limit\u0000max_reply_bytes\u0000operations") {
    return false
  }
  return paging.default_limit === 100
    && paging.max_limit === PAGE_REQUEST_LIMIT
    && paging.max_reply_bytes === MAX_RPC_LINE_BYTES
    && Array.isArray(paging.operations)
    && paging.operations.length === PAGING_V1_OPERATIONS.length
    && paging.operations.every((operation, index) => operation === PAGING_V1_OPERATIONS[index])
}

interface PageData<T> {
  items: T[]
  next_cursor: string | null
  total: number
}

function pageData<T>(value: unknown): PageData<T> {
  const total = isRecord(value) ? value.total : undefined
  if (!isRecord(value)
    || !Array.isArray(value.items)
    || typeof total !== "number"
    || !Number.isSafeInteger(total)
    || total < 0
    || (value.next_cursor !== null && (typeof value.next_cursor !== "string" || value.next_cursor.length === 0))) {
    throw new PagingClientError("invalid-page", "reconciler pagination reply is invalid; retry the command")
  }
  return value as unknown as PageData<T>
}

function pagingError(error: unknown): Error {
  if (!(error instanceof RpcResponseError)) return error instanceof Error ? error : new Error(String(error))
  const guidance: Record<string, string> = {
    "invalid-cursor": "retry the command; the pagination cursor is invalid",
    "snapshot-expired": "retry the command; the pagination snapshot expired again",
    "row-too-large": "reduce the affected data or update the daemon; one result row exceeds the protocol limit",
    "response-too-large": "upgrade the daemon to paging_v1 or reduce the result; the response exceeds the protocol limit",
  }
  const action = guidance[error.code]
  return action
    ? new PagingClientError(error.code, `${error.message}; ${action}`)
    : error
}

async function collectPageSnapshot<T>(
  client: ReconcilerRpcClient,
  operation: VariableCollectionOperation,
  filters: Record<string, unknown>,
): Promise<T[]> {
  const items: T[] = []
  const seenCursors = new Set<string>()
  let cursor: string | null = null
  let expectedTotal: number | undefined

  while (true) {
    if (cursor !== null && !seenCursors.add(cursor)) {
      throw new PagingClientError("invalid-page", "reconciler pagination cursor repeated; retry the command")
    }
    const page: PageData<T> = pageData<T>(await client.request<unknown>(PAGE_OPERATION[operation], {
      ...filters,
      cursor,
      limit: PAGE_REQUEST_LIMIT,
    }))
    const total = expectedTotal ?? page.total
    if (expectedTotal === undefined) expectedTotal = total
    if (page.total !== total || items.length + page.items.length > total) {
      throw new PagingClientError("invalid-page", "reconciler pagination total changed; retry the command")
    }
    items.push(...page.items)
    if (page.next_cursor === null) {
      if (items.length !== expectedTotal) {
        throw new PagingClientError("invalid-page", "reconciler pagination ended before its advertised total; retry the command")
      }
      return items
    }
    if (page.items.length === 0 || items.length === expectedTotal || seenCursors.has(page.next_cursor)) {
      throw new PagingClientError("invalid-page", "reconciler pagination cursor did not advance; retry the command")
    }
    cursor = page.next_cursor
  }
}

/**
 * Reads an entire variable-size collection without mixing pagination snapshots.
 * Older daemons use their legacy collection only when it fits the protocol reply.
 */
export async function requestVariableCollection<T>(
  client: ReconcilerRpcClient,
  operation: VariableCollectionOperation,
  filters: Record<string, unknown>,
): Promise<T[]> {
  const status = await client.request<unknown>("status", {})
  if (!hasExactPagingV1Capability(status)) {
    try {
      return await client.request<T[]>(operation, filters)
    } catch (error) {
      throw pagingError(error)
    }
  }

  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      return await collectPageSnapshot<T>(client, operation, filters)
    } catch (error) {
      if (error instanceof RpcResponseError && error.code === "snapshot-expired" && attempt === 0) continue
      throw pagingError(error)
    }
  }
  throw new PagingClientError("snapshot-expired", "reconciler pagination snapshot expired again; retry the command")
}

export interface UnixReconcilerRpcOptions {
  socketPath: string
  requestId?: () => string
  deadlineMs?: number
}

interface ReplyEnvelope {
  v: number
  kind: string
  request_id: string
  ok: boolean
  data: unknown
  error?: { code?: unknown; message?: unknown }
}

export function resolveReconcilerSocket(environment: Record<string, string | undefined>): string | undefined {
  const runtimeDirectory = environment.SESSION_RECONCILER_RUNTIME_DIR
    ?? (environment.XDG_RUNTIME_DIR ? join(environment.XDG_RUNTIME_DIR, "opencode-session-reconciler") : undefined)
  return runtimeDirectory ? join(runtimeDirectory, "reconciler.sock") : undefined
}

/** A short-lived v1 request client. It never opens tracker SQLite databases. */
export class UnixReconcilerRpcClient implements ReconcilerRpcClient {
  private readonly requestId: () => string
  private readonly deadlineMs: number

  constructor(private readonly options: UnixReconcilerRpcOptions) {
    this.requestId = options.requestId ?? (() => crypto.randomUUID())
    this.deadlineMs = options.deadlineMs ?? RPC_DEADLINE_MS
  }

  request<T>(operation: string, args: Record<string, unknown>): Promise<T> {
    const requestId = this.requestId()
    const line = `${JSON.stringify({ v: 1, kind: "request", request_id: requestId, op: operation, args })}\n`

    return new Promise<T>((resolve, reject) => {
      const socket = createConnection({ path: this.options.socketPath })
      let complete = false
      let received = ""
      const finish = (error?: Error, value?: T) => {
        if (complete) return
        complete = true
        clearTimeout(deadline)
        socket.destroy()
        if (error) reject(error)
        else resolve(value as T)
      }
      const unavailable = () => finish(new DaemonUnavailableError())
      const deadline = setTimeout(unavailable, this.deadlineMs)

      socket.once("error", unavailable)
      socket.once("connect", () => {
        socket.write(line, (error) => {
          if (error) unavailable()
        })
      })
      socket.on("data", (chunk: Buffer) => {
        received += chunk.toString()
        if (Buffer.byteLength(received) > MAX_RPC_LINE_BYTES) {
          finish(new RpcResponseError("INVALID_MESSAGE", "reconciler RPC reply exceeds the protocol limit"))
          return
        }
        const newline = received.indexOf("\n")
        if (newline < 0) return
        let reply: ReplyEnvelope
        try {
          reply = JSON.parse(received.slice(0, newline)) as ReplyEnvelope
        } catch {
          finish(new RpcResponseError("INVALID_MESSAGE", "reconciler RPC reply is not valid JSON"))
          return
        }
        if (reply.v !== 1 || reply.kind !== "reply" || reply.request_id !== requestId || typeof reply.ok !== "boolean") {
          finish(new RpcResponseError("INVALID_MESSAGE", "reconciler RPC reply is invalid"))
          return
        }
        if (!reply.ok) {
          const code = typeof reply.error?.code === "string" ? reply.error.code : "INVALID_MESSAGE"
          const message = typeof reply.error?.message === "string" ? reply.error.message : "reconciler RPC request failed"
          finish(new RpcResponseError(code, message))
          return
        }
        finish(undefined, reply.data as T)
      })
      socket.once("end", () => {
        if (!complete) unavailable()
      })
    })
  }
}
