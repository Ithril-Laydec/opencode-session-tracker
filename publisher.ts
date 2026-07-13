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

type OpenCodeInventoryClient = {
  session: {
    list(): Promise<ApiResponse<unknown[]>>
    status(): Promise<ApiResponse<Record<string, unknown>>>
    messages(input: { path: { id: string } }): Promise<ApiResponse<unknown[]>>
  }
  permission: { list(): Promise<ApiResponse<unknown[]>> }
  question: { list(): Promise<ApiResponse<unknown[]>> }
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
