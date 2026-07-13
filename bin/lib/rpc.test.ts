import { afterEach, describe, expect, test } from "bun:test"
import { mkdtemp, rm } from "node:fs/promises"
import { createServer, type Server } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import {
  DaemonUnavailableError,
  resolveReconcilerSocket,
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

function row(): RpcSessionRow {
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
