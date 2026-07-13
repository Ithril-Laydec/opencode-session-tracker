import { describe, expect, test } from "bun:test"
import { renderCliHelp, runCli } from "./cli"
import { DaemonUnavailableError, type ReconcilerRpcClient, type RpcSessionRow } from "./rpc"
import { stripAnsi } from "./ui"

const HELP_GOLDEN = `
\x1b[1msessions-track\x1b[0m - Track OpenCode session states

\x1b[1mUsage:\x1b[0m
  st                                Interactive mode (current directory, default)
  st --all                          Interactive mode (all projects)
  st --current                      Interactive mode (current directory, same as default)
  st --project <path>               Interactive mode (specific project)
  st close <id>                     Close a session
  st open <id>                      Open a session
  st reopen <id>                    Reopen a session
  st stash <id>                     Stash a session
  st --list                         Non-interactive list (current directory, default)
  st --list --all                   Non-interactive list (all projects)
  st --list --current               Non-interactive list (current directory)
  st --list --project <path>        Non-interactive list (specific project)

\x1b[1mInteractive keys:\x1b[0m
  ↑/k  ↓/j    Navigate
  Tab          Toggle status (open→stash→closed→reopen→...)
  Enter        Open session in its project directory
  o            Open session in current directory
  e            Toggle detail mode (show/hide all session details)
  a            Toggle all / current project
  /            Search (ESC to exit)
  r            Refresh
  g/G          Jump to first/last
  q            Quit

\x1b[1mOptions:\x1b[0m
  --all, -a           Show sessions from all projects (overrides default cwd filter)
  --current, -c       Filter by current directory (same as default, kept for compatibility)
  --project, -p <path> Filter by specific project path
  --list, -l          Non-interactive list mode
  --help, -h          Show this help
`

describe("sessions-track help", () => {
  test("preserves the exact current help golden without contacting the daemon", () => {
    expect(renderCliHelp()).toBe(HELP_GOLDEN)
  })
})

class FakeRpc implements ReconcilerRpcClient {
  readonly calls: Array<{ operation: string; args: Record<string, unknown> }> = []

  constructor(private readonly rows: RpcSessionRow[]) {}

  async request<T>(operation: string, args: Record<string, unknown>): Promise<T> {
    this.calls.push({ operation, args })
    if (operation === "list") return this.rows as T
    throw new Error(`unexpected operation: ${operation}`)
  }
}

function row(overrides: Partial<RpcSessionRow> = {}): RpcSessionRow {
  return {
    session_id: "ses_first",
    project: "/project",
    cwd: "/project",
    title: "First session",
    branch: "main",
    cost: 1.25,
    status: "open",
    priority: 0,
    profile: "personal",
    created_at_unix_ms: 1_704_067_200_000,
    updated_at_unix_ms: 1_704_067_200_000,
    effective_state: "idle",
    workspace: 3,
    ...overrides,
  }
}

describe("sessions-track daemon list", () => {
  test("uses fake RPC list data and preserves the compatible seven-column listing golden", async () => {
    const rpc = new FakeRpc([
      row({ session_id: "ses_closed", status: "closed", cost: 0, title: "Closed session" }),
      row({ session_id: "ses_first", status: "open", cost: 1.25, title: "First session" }),
    ])
    const stdout: string[] = []
    const stderr: string[] = []

    const code = await runCli(["--list", "--project", "/project"], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: (line) => stderr.push(line),
    })

    expect(code).toBe(0)
    expect(rpc.calls).toEqual([{ operation: "list", args: { project: "/project" } }])
    expect(stderr).toEqual([])
    const golden = "\nSessions for /project\n\n" +
        "   OPEN  Jan 1, 2024        First session                           $1.25 /project                  \n" +
        "────────────────────────────────────────────────────────────────────────\n" +
        "  CLOSED Jan 1, 2024        Closed session                                /project                 "
    const output = stripAnsi(stdout.join(""))
    expect(output.trimEnd()).toBe(golden.trimEnd())
    expect(output).toEndWith("\n\n")
  })

  test("lets --all override --project before the daemon request", async () => {
    const rpc = new FakeRpc([row()])

    const code = await runCli(["--list", "--project", "/ignored", "--all"], {
      rpc,
      cwd: () => "/current",
      stdout: () => {},
      stderr: () => {},
    })

    expect(code).toBe(0)
    expect(rpc.calls).toEqual([{ operation: "list", args: { project: null } }])
  })

  test("fails closed with the required diagnostic when the daemon is unavailable", async () => {
    const stdout: string[] = []
    const stderr: string[] = []
    const rpc: ReconcilerRpcClient = {
      request: async () => {
        throw new DaemonUnavailableError()
      },
    }

    const code = await runCli(["--list"], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: (line) => stderr.push(line),
    })

    expect(code).toBe(1)
    expect(stdout).toEqual([])
    expect(stderr).toEqual(["sessions-track: reconciler daemon unavailable\n"])
  })
})

describe("sessions-track daemon status commands", () => {
  test("matches a prefix then writes status through fake RPC with the current badge output", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
        if (operation === "match_prefix") return [row({ session_id: "ses_target_123456789", title: "Target session" })] as T
        if (operation === "set_status") return row({ status: "closed" }) as T
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const stdout: string[] = []
    const stderr: string[] = []

    const code = await runCli(["close", "ses_target"], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: (line) => stderr.push(line),
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "match_prefix", args: { prefix: "ses_target" } },
      { operation: "set_status", args: { session_id: "ses_target_123456789", status: "closed" } },
    ])
    expect(stripAnsi(stdout.join(""))).toBe("CLOSED Target session ses_target_12345\n")
    expect(stderr).toEqual([])
  })

  test("preserves the no-match and ambiguous-prefix diagnostics without any status write", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
        if (operation === "match_prefix") {
          return [
            row({ session_id: "ses_abcdefghijklmno1", title: "First" }),
            row({ session_id: "ses_abcdefghijklmno2", title: "Second" }),
          ] as T
        }
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const stderr: string[] = []

    const code = await runCli(["reopen", "ses_abc"], {
      rpc,
      cwd: () => "/current",
      stdout: () => {},
      stderr: (line) => stderr.push(line),
    })

    expect(code).toBe(1)
    expect(calls).toEqual([{ operation: "match_prefix", args: { prefix: "ses_abc" } }])
    expect(stripAnsi(stderr.join(""))).toBe(
      'Multiple sessions match "ses_abc":\n  ses_abcdefghijkl  First\n  ses_abcdefghijkl  Second\nBe more specific.\n',
    )
  })
})
