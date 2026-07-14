import { afterEach, describe, expect, test } from "bun:test"
import { mkdtemp, rm } from "node:fs/promises"
import { createServer, type Server } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  DaemonUnavailableError,
  hasExactPagingV1Capability,
  PagingClientError,
  requestVariableCollection,
  type ReconcilerRpcClient,
  resolveReconcilerSocket,
  RpcResponseError,
  type RpcSessionRow,
  UnixReconcilerRpcClient,
} from "./rpc"

const temporaryDirectories: string[] = []

afterEach(async () => {
  await Promise.all(temporaryDirectories.splice(0).map((directory) => rm(directory, { force: true, recursive: true })))
})

async function temporarySocket(): Promise<string> {
  const directory = await mkdtemp(join(tmpdir(), "session-tracker-rpc-"))
  temporaryDirectories.push(directory)
  return join(directory, "reconciler.sock")
}

async function listen(server: Server, socketPath: string): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject)
    server.listen(socketPath, () => {
      server.off("error", reject)
      resolve()
    })
  })
}

async function close(server: Server): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    server.close((error) => error ? reject(error) : resolve())
  })
}

function row(overrides: Partial<RpcSessionRow> = {}): RpcSessionRow {
  return {
    session_id: "ses_rpc",
    project: "/project",
    cwd: "/project",
    title: "RPC session",
    branch: "main",
    cost: 3.5,
    status: "open",
    priority: 2,
    profile: "personal",
    created_at_unix_ms: 1_704_067_200_000,
    updated_at_unix_ms: 1_704_067_201_000,
    effective_state: "idle",
    workspace: 3,
    ...overrides,
  }
}

describe("UnixReconcilerRpcClient", () => {
  test("sends a v1 list request to a fake daemon and returns its complete row DTO", async () => {
    const socketPath = await temporarySocket()
    const requests: Array<Record<string, unknown>> = []
    const server = createServer((socket) => {
      socket.setEncoding("utf8")
      socket.once("data", (line: string) => {
        const request = JSON.parse(line) as Record<string, unknown>
        requests.push(request)
        socket.end(`${JSON.stringify({ v: 1, kind: "reply", request_id: request.request_id, ok: true, data: [row()] })}\n`)
      })
    })
    await listen(server, socketPath)

    try {
      const client = new UnixReconcilerRpcClient({ socketPath, requestId: () => "550e8400-e29b-41d4-a716-446655440000" })
      const rows = await client.request<RpcSessionRow[]>("list", { project: null })

      expect(requests).toEqual([{
        v: 1,
        kind: "request",
        request_id: "550e8400-e29b-41d4-a716-446655440000",
        op: "list",
        args: { project: null },
      }])
      expect(rows).toEqual([row()])
    } finally {
      await close(server)
    }
  })

  test("maps an absent daemon socket to the explicit unavailable error without a fallback", async () => {
    const client = new UnixReconcilerRpcClient({ socketPath: await temporarySocket() })

    try {
      await client.request("list", { project: null })
      throw new Error("request unexpectedly succeeded")
    } catch (error) {
      expect(error).toBeInstanceOf(DaemonUnavailableError)
    }
  })

  test("uses the explicit runtime directory before the XDG runtime fallback", () => {
    expect(resolveReconcilerSocket({
      SESSION_RECONCILER_RUNTIME_DIR: "/runtime/explicit",
      XDG_RUNTIME_DIR: "/runtime/xdg",
    })).toBe("/runtime/explicit/reconciler.sock")
    expect(resolveReconcilerSocket({ XDG_RUNTIME_DIR: "/runtime/xdg" }))
      .toBe("/runtime/xdg/opencode-session-reconciler/reconciler.sock")
  })
})

describe("paging_v1 capability validation", () => {
  test("accepts only the exact advertised paging capability contract", () => {
    expect(hasExactPagingV1Capability({
      capabilities: {
        paging_v1: {
          operations: [
            "list_page",
            "match_prefix_page",
            "list_priority_page",
            "restore_candidates_page",
            "active_kitty_targets_page",
          ],
          default_limit: 100,
          max_limit: 250,
          max_reply_bytes: 65_536,
        },
      },
    })).toBe(true)
  })

  test("rejects absent, reordered, and extended paging capability metadata", () => {
    expect(hasExactPagingV1Capability({ capabilities: {} })).toBe(false)
    expect(hasExactPagingV1Capability({
      capabilities: {
        paging_v1: {
          operations: [
            "match_prefix_page",
            "list_page",
            "list_priority_page",
            "restore_candidates_page",
            "active_kitty_targets_page",
          ],
          default_limit: 100,
          max_limit: 250,
          max_reply_bytes: 65_536,
        },
      },
    })).toBe(false)
    expect(hasExactPagingV1Capability({
      capabilities: {
        paging_v1: {
          operations: [
            "list_page",
            "match_prefix_page",
            "list_priority_page",
            "restore_candidates_page",
            "active_kitty_targets_page",
          ],
          default_limit: 100,
          max_limit: 250,
          max_reply_bytes: 65_536,
          future_extension: true,
        },
      },
    })).toBe(false)
  })
})

describe("paged variable collections", () => {
  test("validates status then aggregates ordered list pages with the original filter and row cost", async () => {
    const socketPath = await temporarySocket()
    const requests: Array<{ op: string; args: Record<string, unknown> }> = []
    const server = createServer((socket) => {
      socket.setEncoding("utf8")
      socket.once("data", (line: string) => {
        const request = JSON.parse(line) as { request_id: string; op: string; args: Record<string, unknown> }
        requests.push({ op: request.op, args: request.args })
        const data = request.op === "status"
          ? {
              capabilities: {
                paging_v1: {
                  operations: [
                    "list_page",
                    "match_prefix_page",
                    "list_priority_page",
                    "restore_candidates_page",
                    "active_kitty_targets_page",
                  ],
                  default_limit: 100,
                  max_limit: 250,
                  max_reply_bytes: 65_536,
                },
              },
            }
          : request.args.cursor === null
            ? { items: [row({ session_id: "ses_first", cost: 1.25 }), row({ session_id: "ses_second", cost: 2.5 })], next_cursor: "cursor-2", total: 3 }
            : { items: [row({ session_id: "ses_third", cost: 3.75 })], next_cursor: null, total: 3 }
        socket.end(`${JSON.stringify({ v: 1, kind: "reply", request_id: request.request_id, ok: true, data })}\n`)
      })
    })
    await listen(server, socketPath)

    try {
      const client = new UnixReconcilerRpcClient({ socketPath })
      const rows = await requestVariableCollection<RpcSessionRow>(client, "list", { project: "/project" })

      expect(rows.map((entry) => entry.session_id)).toEqual(["ses_first", "ses_second", "ses_third"])
      expect(rows.map((entry) => entry.cost)).toEqual([1.25, 2.5, 3.75])
      expect(requests).toEqual([
        { op: "status", args: {} },
        { op: "list_page", args: { project: "/project", cursor: null, limit: 250 } },
        { op: "list_page", args: { project: "/project", cursor: "cursor-2", limit: 250 } },
      ])
    } finally {
      await close(server)
    }
  })

  test("pages every variable operation through immutable 8,612-row Unix snapshots despite concurrent mutation", async () => {
    const socketPath = await temporarySocket()
    const collections = new Map<string, Array<{ id: string; cost: number }>>([
      ["list", Array.from({ length: 8_612 }, (_, index) => ({ id: `list-${index}`, cost: index + 0.5 }))],
      ["match_prefix", Array.from({ length: 8_612 }, (_, index) => ({ id: `match-${index}`, cost: index + 0.5 }))],
      ["list_priority", Array.from({ length: 8_612 }, (_, index) => ({ id: `priority-${index}`, cost: index + 0.5 }))],
      ["restore_candidates", Array.from({ length: 8_612 }, (_, index) => ({ id: `restore-${index}`, cost: index + 0.5 }))],
      ["active_kitty_targets", Array.from({ length: 8_612 }, (_, index) => ({ id: `kitty-${index}`, cost: index + 0.5 }))],
    ])
    const pageOperations = [
      ["list", "list_page", { project: "/project" }],
      ["match_prefix", "match_prefix_page", { prefix: "ses_" }],
      ["list_priority", "list_priority_page", { project: null, cwd: null }],
      ["restore_candidates", "restore_candidates_page", {}],
      ["active_kitty_targets", "active_kitty_targets_page", {}],
    ] as const
    const snapshots = new Map<string, Array<{ id: string; cost: number }>>()
    const pageRequests: Array<{ op: string; args: Record<string, unknown> }> = []
    let nextSnapshot = 0
    const server = createServer((socket) => {
      socket.setEncoding("utf8")
      socket.once("data", (line: string) => {
        const request = JSON.parse(line) as { request_id: string; op: string; args: Record<string, unknown> }
        if (request.op === "status") {
          socket.end(`${JSON.stringify({
            v: 1,
            kind: "reply",
            request_id: request.request_id,
            ok: true,
            data: {
              capabilities: {
                paging_v1: {
                  operations: ["list_page", "match_prefix_page", "list_priority_page", "restore_candidates_page", "active_kitty_targets_page"],
                  default_limit: 100,
                  max_limit: 250,
                  max_reply_bytes: 65_536,
                },
              },
            },
          })}\n`)
          return
        }
        const mapping = pageOperations.find(([, page]) => page === request.op)
        if (!mapping) throw new Error(`unexpected operation: ${request.op}`)
        pageRequests.push({ op: request.op, args: request.args })
        const [legacy] = mapping
        const cursor = request.args.cursor
        let snapshotId: string
        let offset: number
        if (cursor === null) {
          snapshotId = `${legacy}-${nextSnapshot++}`
          snapshots.set(snapshotId, [...collections.get(legacy)!])
          collections.set(legacy, [{ id: `${legacy}-mutated`, cost: -1 }])
          offset = 0
        } else {
          const [id, encodedOffset] = String(cursor).split(":")
          snapshotId = id
          offset = Number(encodedOffset)
        }
        const snapshot = snapshots.get(snapshotId)!
        const limit = Number(request.args.limit)
        const items = snapshot.slice(offset, offset + limit)
        const nextOffset = offset + items.length
        const data = {
          items,
          next_cursor: nextOffset < snapshot.length ? `${snapshotId}:${nextOffset}` : null,
          total: snapshot.length,
        }
        socket.end(`${JSON.stringify({ v: 1, kind: "reply", request_id: request.request_id, ok: true, data })}\n`)
      })
    })
    await listen(server, socketPath)

    try {
      const client = new UnixReconcilerRpcClient({ socketPath })
      for (const [operation, pageOperation, filters] of pageOperations) {
        const prefix = operation === "match_prefix"
          ? "match"
          : operation === "list_priority"
            ? "priority"
            : operation === "active_kitty_targets"
              ? "kitty"
              : operation === "restore_candidates"
                ? "restore"
                : "list"
        const initialIds = Array.from({ length: 8_612 }, (_, index) => `${prefix}-${index}`)
        const result = await requestVariableCollection<{ id: string; cost: number }>(client, operation, filters)
        expect(result).toHaveLength(8_612)
        expect(result.map((entry) => entry.id)).toEqual(initialIds)
        expect(result[0]!.cost).toBe(0.5)
        expect(result.at(-1)!.cost).toBe(8_611.5)
        const operationRequests = pageRequests.filter((request) => request.op === pageOperation)
        expect(operationRequests).toHaveLength(35)
        for (const request of operationRequests) {
          expect(request.args).toMatchObject({ ...filters, limit: 250 })
        }
      }
    } finally {
      await close(server)
    }
  })

  test("restarts one expired snapshot from page one and never combines its rows with the replacement", async () => {
    const socketPath = await temporarySocket()
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    let pageCalls = 0
    const server = createServer((socket) => {
      socket.setEncoding("utf8")
      socket.once("data", (line: string) => {
        const request = JSON.parse(line) as { request_id: string; op: string; args: Record<string, unknown> }
        calls.push({ operation: request.op, args: request.args })
        if (request.op === "status") {
          socket.end(`${JSON.stringify({
            v: 1,
            kind: "reply",
            request_id: request.request_id,
            ok: true,
            data: { capabilities: { paging_v1: { operations: ["list_page", "match_prefix_page", "list_priority_page", "restore_candidates_page", "active_kitty_targets_page"], default_limit: 100, max_limit: 250, max_reply_bytes: 65_536 } } },
          })}\n`)
          return
        }
        pageCalls += 1
        if (pageCalls === 2) {
          socket.end(`${JSON.stringify({ v: 1, kind: "reply", request_id: request.request_id, ok: false, data: {}, error: { code: "snapshot-expired", message: "snapshot expired" } })}\n`)
          return
        }
        const data = pageCalls === 1
          ? { items: [row({ session_id: "ses_stale" })], next_cursor: "expired", total: 2 }
          : { items: [row({ session_id: "ses_fresh" })], next_cursor: null, total: 1 }
        socket.end(`${JSON.stringify({ v: 1, kind: "reply", request_id: request.request_id, ok: true, data })}\n`)
      })
    })
    await listen(server, socketPath)

    try {
      const rows = await requestVariableCollection<RpcSessionRow>(new UnixReconcilerRpcClient({ socketPath }), "list", { project: null })

      expect(rows.map((entry) => entry.session_id)).toEqual(["ses_fresh"])
      expect(calls).toEqual([
        { operation: "status", args: {} },
        { operation: "list_page", args: { project: null, cursor: null, limit: 250 } },
        { operation: "list_page", args: { project: null, cursor: "expired", limit: 250 } },
        { operation: "list_page", args: { project: null, cursor: null, limit: 250 } },
      ])
    } finally {
      await close(server)
    }
  })

  test("stops immediately on invalid cursors and malformed non-advancing page metadata", async () => {
    const invalidCursorCalls: string[] = []
    const invalidCursorClient: ReconcilerRpcClient = {
      request: async <T>(operation: string) => {
        invalidCursorCalls.push(operation)
        if (operation === "status") return {
          capabilities: {
            paging_v1: {
              operations: ["list_page", "match_prefix_page", "list_priority_page", "restore_candidates_page", "active_kitty_targets_page"],
              default_limit: 100,
              max_limit: 250,
              max_reply_bytes: 65_536,
            },
          },
        } as T
        throw new RpcResponseError("invalid-cursor", "cursor did not match the snapshot")
      },
    }
    try {
      await requestVariableCollection(invalidCursorClient, "list", { project: null })
      throw new Error("invalid cursor unexpectedly succeeded")
    } catch (error) {
      expect(error).toBeInstanceOf(PagingClientError)
      expect((error as PagingClientError).code).toBe("invalid-cursor")
      expect((error as Error).message).toContain("retry the command")
    }
    expect(invalidCursorCalls).toEqual(["status", "list_page"])

    const loopingClient: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        if (operation === "status") return {
          capabilities: {
            paging_v1: {
              operations: ["list_page", "match_prefix_page", "list_priority_page", "restore_candidates_page", "active_kitty_targets_page"],
              default_limit: 100,
              max_limit: 250,
              max_reply_bytes: 65_536,
            },
          },
        } as T
        return {
          items: [row({ session_id: String(args.cursor ?? "first") })],
          next_cursor: "repeated",
          total: 3,
        } as T
      },
    }
    await expect(requestVariableCollection(loopingClient, "list", { project: null }))
      .rejects.toMatchObject({ code: "invalid-page" })

    let mismatchedTotalPage = 0
    const mismatchedTotalClient: ReconcilerRpcClient = {
      request: async <T>(operation: string) => {
        if (operation === "status") return {
          capabilities: {
            paging_v1: {
              operations: ["list_page", "match_prefix_page", "list_priority_page", "restore_candidates_page", "active_kitty_targets_page"],
              default_limit: 100,
              max_limit: 250,
              max_reply_bytes: 65_536,
            },
          },
        } as T
        mismatchedTotalPage += 1
        return mismatchedTotalPage === 1
          ? { items: [row()], next_cursor: "next", total: 2 } as T
          : { items: [row({ session_id: "ses_second" })], next_cursor: null, total: 3 } as T
      },
    }
    await expect(requestVariableCollection(mismatchedTotalClient, "list", { project: null }))
      .rejects.toMatchObject({ code: "invalid-page", message: expect.stringContaining("total changed") })
  })

  test("uses only the fitting legacy collection for absent or mismatched capabilities and surfaces an oversized reply", async () => {
    const fallbackCalls: string[] = []
    const fallbackClient: ReconcilerRpcClient = {
      request: async <T>(operation: string) => {
        fallbackCalls.push(operation)
        if (operation === "status") return { capabilities: {} } as T
        if (operation === "match_prefix") return [row({ session_id: "ses_legacy" })] as T
        throw new Error(`unexpected operation: ${operation}`)
      },
    }

    await expect(requestVariableCollection<RpcSessionRow>(fallbackClient, "match_prefix", { prefix: "ses" }))
      .resolves.toEqual([row({ session_id: "ses_legacy" })])
    expect(fallbackCalls).toEqual(["status", "match_prefix"])

    const oversizedCalls: string[] = []
    const oversizedLegacyClient: ReconcilerRpcClient = {
      request: async <T>(operation: string) => {
        oversizedCalls.push(operation)
        if (operation === "status") return {
          capabilities: {
            paging_v1: {
              operations: ["list_page", "match_prefix_page", "list_priority_page", "restore_candidates_page", "active_kitty_targets_page"],
              default_limit: 100,
              max_limit: 200,
              max_reply_bytes: 65_536,
            },
          },
        } as T
        throw new RpcResponseError("response-too-large", "response exceeds protocol limit")
      },
    }

    await expect(requestVariableCollection(oversizedLegacyClient, "list", { project: null }))
      .rejects.toMatchObject({ code: "response-too-large", message: expect.stringContaining("upgrade the daemon to paging_v1") })
    expect(oversizedCalls).toEqual(["status", "list"])
  })
})
