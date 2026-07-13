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

export const RPC_DEADLINE_MS = 2_000
const MAX_RPC_LINE_BYTES = 65_536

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
