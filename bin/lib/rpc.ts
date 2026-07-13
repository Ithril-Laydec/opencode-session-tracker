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
