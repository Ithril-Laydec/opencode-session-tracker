import { describe, expect, test } from "bun:test"
import { renderCliHelp, runCli } from "./cli"
import { DaemonUnavailableError, RpcResponseError, type ReconcilerRpcClient, type RpcSessionRow } from "./rpc"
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
    if (operation === "status") return { capabilities: {} } as T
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
  test("st -a hides migrated children while preserving legitimate Untitled roots", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rootRows = [
      row({ session_id: "ses_root_untitled", title: "", project: "/root" }),
      row({ session_id: "ses_root_titled", title: "Root title", project: "/other" }),
    ]
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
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
        if (operation === "list_page") {
          expect(args.project).toBeNull() // Rust root fixture excludes durable children before this seam.
          return { items: rootRows, next_cursor: null, total: rootRows.length } as T
        }
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const stdout: string[] = []

    const code = await runCli(["--list", "-a"], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: () => {},
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list_page", args: { project: null, cursor: null, limit: 250 } },
    ])
    const output = stripAnsi(stdout.join(""))
    expect(output).toContain("(untitled)")
    expect(output).toContain("Root title")
    expect(output).not.toContain("migrated-child")
  })

  test("literal --all renders the same legitimate Untitled root set through the paged RPC path", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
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
        if (operation === "list_page") {
          expect(args.project).toBeNull()
          return {
            items: [
              row({ session_id: "ses_root_untitled", title: "", project: "/root" }),
              row({ session_id: "ses_root_titled", title: "Root title", project: "/other" }),
            ],
            next_cursor: null,
            total: 2,
          } as T
        }
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const stdout: string[] = []

    const code = await runCli(["--list", "--all"], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: () => {},
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list_page", args: { project: null, cursor: null, limit: 250 } },
    ])
    const output = stripAnsi(stdout.join(""))
    expect(output).toContain("(untitled)")
    expect(output).toContain("Root title")
    expect(output).not.toContain("migrated-child")
  })

  test("uses an exact paging capability to render paged rows without losing the compatible cost output", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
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
        if (operation === "list_page") return {
          items: [row({ session_id: "ses_paged", title: "Paged session", cost: 4.5 })],
          next_cursor: null,
          total: 1,
        } as T
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const stdout: string[] = []

    const code = await runCli(["--list", "--project", "/project"], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: () => {},
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list_page", args: { project: "/project", cursor: null, limit: 250 } },
    ])
    expect(stripAnsi(stdout.join(""))).toContain("$4.50")
  })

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
    expect(rpc.calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list", args: { project: "/project" } },
    ])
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
    expect(rpc.calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list", args: { project: null } },
    ])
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

  test("only normalizes the title-source RPC response error", async () => {
    const error = new RpcResponseError("UNRELATED_FAILURE", "unexpected reconciler failure")
    try {
      await runCli(["--list"], {
        rpc: { request: async () => { throw error } },
        cwd: () => "/current",
        stdout: () => {},
        stderr: () => {},
      })
      throw new Error("runCli unexpectedly resolved")
    } catch (caught) {
      expect(caught).toBe(error)
    }
  })

  test("keeps the legacy fallback bounded and reports oversized rows or responses as actionable failures", async () => {
    const calls: string[] = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string) => {
        calls.push(operation)
        if (operation === "status") return {
          capabilities: {
            paging_v1: {
              operations: ["list_page", "match_prefix_page", "list_priority_page", "restore_candidates_page", "active_kitty_targets_page"],
              default_limit: 100,
              max_limit: 249,
              max_reply_bytes: 65_536,
            },
          },
        } as T
        throw new RpcResponseError("response-too-large", "response exceeds protocol limit")
      },
    }
    const stderr: string[] = []

    const code = await runCli(["--list"], {
      rpc,
      cwd: () => "/current",
      stdout: () => {},
      stderr: (line) => stderr.push(line),
    })

    expect(code).toBe(1)
    expect(calls).toEqual(["status", "list"])
    expect(stderr).toEqual([
      "sessions-track: response exceeds protocol limit; upgrade the daemon to paging_v1 or reduce the result; the response exceeds the protocol limit\n",
    ])

    const rowCalls: string[] = []
    const rowClient: ReconcilerRpcClient = {
      request: async <T>(operation: string) => {
        rowCalls.push(operation)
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
        throw new RpcResponseError("row-too-large", "row exceeds protocol limit")
      },
    }
    const rowStderr: string[] = []

    const rowCode = await runCli(["--list"], {
      rpc: rowClient,
      cwd: () => "/current",
      stdout: () => {},
      stderr: (line) => rowStderr.push(line),
    })

    expect(rowCode).toBe(1)
    expect(rowCalls).toEqual(["status", "list_page"])
    expect(rowStderr).toEqual([
      "sessions-track: row exceeds protocol limit; reduce the affected data or update the daemon; one result row exceeds the protocol limit\n",
    ])
  })
})

describe("sessions-track daemon status commands", () => {
  test("matches a prefix then writes status through fake RPC with the current badge output", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
        if (operation === "status") return { capabilities: {} } as T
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
      { operation: "status", args: {} },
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
        if (operation === "status") return { capabilities: {} } as T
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
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "match_prefix", args: { prefix: "ses_abc" } },
    ])
    expect(stripAnsi(stderr.join(""))).toBe(
      'Multiple sessions match "ses_abc":\n  ses_abcdefghijkl  First\n  ses_abcdefghijkl  Second\nBe more specific.\n',
    )
  })
})

async function* inputChunks(...chunks: string[]): AsyncGenerator<string> {
  yield* chunks
}

describe("sessions-track interactive daemon flow", () => {
  test("interactive a hides migrated children while preserving Untitled roots", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const capability = {
      capabilities: {
        paging_v1: {
          operations: ["list_page", "match_prefix_page", "list_priority_page", "restore_candidates_page", "active_kitty_targets_page"],
          default_limit: 100,
          max_limit: 250,
          max_reply_bytes: 65_536,
        },
      },
    }
    const currentRoot = row({ session_id: "ses_current_root", title: "Current root", project: "/current" })
    const allRoots = [
      row({ session_id: "ses_root_untitled", title: "", project: "/root" }),
      row({ session_id: "ses_root_titled", title: "All root", project: "/other" }),
    ]
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
        if (operation === "status") return capability as T
        if (operation === "list_page") {
          const items = args.project === null ? allRoots : [currentRoot]
          return { items, next_cursor: null, total: items.length } as T
        }
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const stdout: string[] = []

    const code = await runCli([], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: () => {},
      interactive: {
        input: inputChunks("a", "q"),
        rows: 24,
        enter: () => {},
        exit: () => {},
      },
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list_page", args: { project: "/current", cursor: null, limit: 250 } },
      { operation: "status", args: {} },
      { operation: "list_page", args: { project: null, cursor: null, limit: 250 } },
    ])
    const output = stripAnsi(stdout.join(""))
    expect(output).toContain("All sessions")
    expect(output).toContain("(untitled)")
    expect(output).toContain("All root")
    expect(output).not.toContain("migrated-child")
  })

  test("uses paged list data for the TUI without changing its visible cost/header contract", async () => {
    const calls: string[] = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string) => {
        calls.push(operation)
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
        if (operation === "list_page") return {
          items: [row({ title: "Paged TUI session", cost: 8.25 })],
          next_cursor: null,
          total: 1,
        } as T
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const stdout: string[] = []

    const code = await runCli([], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: () => {},
      interactive: {
        input: inputChunks("q"),
        rows: 24,
        enter: () => {},
        exit: () => {},
      },
    })

    expect(code).toBe(0)
    expect(calls).toEqual(["status", "list_page"])
    const output = stripAnsi(stdout.join(""))
    expect(output).toContain("Sessions for /current")
    expect(output).toContain("Paged TUI session")
    expect(output).toContain("$8.25")
  })

  test("prepares the selected launch through RPC before handing its preserved profile to the wrapper", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
        if (operation === "status") return { capabilities: {} } as T
        if (operation === "list") return [row({ profile: "gen", project: "/project" })] as T
        if (operation === "prepare_launch") {
          return { session_id: "ses_first", cwd: "/current", profile: "gen" } as T
        }
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const launched: Array<{ sessionId: string; cwd: string; profile: string }> = []
    const lifecycle: string[] = []

    const code = await runCli([], {
      rpc,
      cwd: () => "/current",
      stdout: () => {},
      stderr: () => {},
      interactive: {
        input: inputChunks("o", "y"),
        rows: 24,
        enter: () => lifecycle.push("enter"),
        exit: () => lifecycle.push("exit"),
      },
      onLaunch: (info) => launched.push(info),
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list", args: { project: "/current" } },
      { operation: "prepare_launch", args: { session_id: "ses_first", cwd: "/current" } },
    ])
    expect(launched).toEqual([{ sessionId: "ses_first", cwd: "/current", profile: "gen" }])
    expect(lifecycle).toEqual(["enter", "exit"])
  })

  test("writes a Tab status change through RPC and keeps the TUI lifecycle balanced", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
        if (operation === "status") return { capabilities: {} } as T
        if (operation === "list") return [row({ status: "open" })] as T
        if (operation === "set_status") return row({ status: "stash" }) as T
        throw new Error(`unexpected operation: ${operation}`)
      },
    }
    const lifecycle: string[] = []

    const code = await runCli([], {
      rpc,
      cwd: () => "/current",
      stdout: () => {},
      stderr: () => {},
      interactive: {
        input: inputChunks("\t", "q"),
        rows: 24,
        enter: () => lifecycle.push("enter"),
        exit: () => lifecycle.push("exit"),
      },
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list", args: { project: "/current" } },
      { operation: "set_status", args: { session_id: "ses_first", status: "stash" } },
    ])
    expect(lifecycle).toEqual(["enter", "exit"])
  })

  test("writes Tab status through RPC for the selected filtered row rather than its unfiltered index", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
        if (operation === "status") return { capabilities: {} } as T
        if (operation === "list") {
          return [
            row({ session_id: "ses_hidden", title: "Hidden session", status: "open" }),
            row({ session_id: "ses_selected", title: "Target session", status: "closed" }),
          ] as T
        }
        if (operation === "set_status") return row({ session_id: "ses_selected", status: "reopen" }) as T
        throw new Error(`unexpected operation: ${operation}`)
      },
    }

    const code = await runCli([], {
      rpc,
      cwd: () => "/current",
      stdout: () => {},
      stderr: () => {},
      interactive: {
        input: inputChunks("/", "T", "a", "r", "g", "e", "t", "\t", "q"),
        rows: 24,
        enter: () => {},
        exit: () => {},
      },
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list", args: { project: "/current" } },
      { operation: "set_status", args: { session_id: "ses_selected", status: "reopen" } },
    ])
  })

  test("loads live priority rows and sends the preserved Alt-k priority increment through RPC", async () => {
    const calls: Array<{ operation: string; args: Record<string, unknown> }> = []
    const rpc: ReconcilerRpcClient = {
      request: async <T>(operation: string, args: Record<string, unknown>) => {
        calls.push({ operation, args })
        if (operation === "status") return { capabilities: {} } as T
        if (operation === "list") return [row()] as T
        if (operation === "list_priority") return [row({ priority: 2 })] as T
        if (operation === "set_priority") return row({ priority: 3 }) as T
        throw new Error(`unexpected operation: ${operation}`)
      },
    }

    const code = await runCli([], {
      rpc,
      cwd: () => "/current",
      stdout: () => {},
      stderr: () => {},
      interactive: {
        input: inputChunks("p", "\x1bk", "q"),
        rows: 24,
        enter: () => {},
        exit: () => {},
      },
    })

    expect(code).toBe(0)
    expect(calls).toEqual([
      { operation: "status", args: {} },
      { operation: "list", args: { project: "/current" } },
      { operation: "status", args: {} },
      { operation: "list_priority", args: { project: null, cwd: null } },
      { operation: "set_priority", args: { session_id: "ses_first", priority: 3 } },
      { operation: "status", args: {} },
      { operation: "list_priority", args: { project: null, cwd: null } },
    ])
  })

  test("renders the current interactive header, cost column, keybindings, and footer from fake RPC rows", async () => {
    const rpc = new FakeRpc([row({ project: "/current", title: "Interactive session", cost: 1.25 })])
    const stdout: string[] = []

    const code = await runCli([], {
      rpc,
      cwd: () => "/current",
      stdout: (line) => stdout.push(line),
      stderr: () => {},
      interactive: {
        input: inputChunks("q"),
        rows: 24,
        enter: () => {},
        exit: () => {},
      },
    })

    const output = stripAnsi(stdout.join(""))
    expect(code).toBe(0)
    expect(stdout.join("")).toStartWith("\x1b[2J\x1b[H")
    expect(output).toContain("Sessions for /current")
    expect(output).toContain("Interactive session")
    expect(output).toContain("$1.25")
    expect(output).toContain("Tab toggle status")
    expect(output).toContain("1 session")
  })
})
