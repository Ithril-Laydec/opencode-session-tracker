import { C } from "./ui"
import { resolveFilterProject } from "./core"
import type { Session } from "./types"
import { formatRow, renderHeader, separatorLine } from "./ui"
import { DaemonUnavailableError, type ReconcilerRpcClient, type RpcSessionRow } from "./rpc"

export function renderCliHelp(): string {
  return `
${C.bold}sessions-track${C.reset} - Track OpenCode session states

${C.bold}Usage:${C.reset}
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

${C.bold}Interactive keys:${C.reset}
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

${C.bold}Options:${C.reset}
  --all, -a           Show sessions from all projects (overrides default cwd filter)
  --current, -c       Filter by current directory (same as default, kept for compatibility)
  --project, -p <path> Filter by specific project path
  --list, -l          Non-interactive list mode
  --help, -h          Show this help
`
}

export interface CliDependencies {
  rpc: ReconcilerRpcClient
  cwd: () => string
  stdout: (line: string) => void
  stderr: (line: string) => void
}

function formatTimestamp(unixMilliseconds: number): string {
  return new Date(unixMilliseconds).toISOString().replace("T", " ").replace(/\.\d{3}Z$/, "")
}

function sessionFromRpc(row: RpcSessionRow): Session {
  return {
    session_id: row.session_id,
    project: row.project,
    title: row.title,
    status: row.status,
    cost: row.cost,
    created_at: formatTimestamp(row.created_at_unix_ms),
    updated_at: formatTimestamp(row.updated_at_unix_ms),
    priority: row.priority,
    cwd: row.cwd,
    branch: row.branch ?? undefined,
    profile: row.profile,
  }
}

function statusGroup(status: Session["status"]): number {
  if (status === "open" || status === "reopen") return 0
  if (status === "stash") return 1
  return 2
}

function sortForListing(rows: Session[]): Session[] {
  return [...rows].sort((first, second) => {
    const groupDifference = statusGroup(first.status) - statusGroup(second.status)
    if (groupDifference !== 0) return groupDifference
    return Date.parse(second.updated_at) - Date.parse(first.updated_at)
  })
}

function renderList(rows: Session[], filterProject: string | null): string {
  if (rows.length === 0) {
    let output = `${C.dim}No tracked sessions found.${C.reset}\n`
    if (filterProject) {
      output += `${C.dim}Try --all / -a to see sessions from all projects.${C.reset}\n`
    }
    return output
  }

  const stashIndex = rows.findIndex((row) => row.status === "stash")
  const closedIndex = rows.findIndex((row) => row.status === "closed")
  let output = `\n${renderHeader(filterProject)}\n\n`
  for (let index = 0; index < rows.length; index++) {
    if (index === stashIndex || index === closedIndex) output += `${separatorLine()}\n`
    output += `${formatRow(rows[index], false, true)}\n`
  }
  return `${output}\n`
}

function isHelp(args: string[]): boolean {
  return args.includes("--help") || args.includes("-h")
}

export async function runCli(args: string[], dependencies: CliDependencies): Promise<number> {
  if (isHelp(args)) {
    dependencies.stdout(renderCliHelp())
    return 0
  }

  const flags = args.filter((argument) => argument.startsWith("-"))
  const showAll = flags.includes("--all") || flags.includes("-a")
  const isCurrent = flags.includes("--current") || flags.includes("-c")
  const projectIndex = args.findIndex((argument) => argument === "--project" || argument === "-p")
  const projectFlag = projectIndex === -1 ? null : args[projectIndex + 1] ?? null
  const filterProject = resolveFilterProject({
    showAll,
    projectFlag,
    isCurrent,
    cwd: dependencies.cwd(),
  })
  const nonInteractive = flags.includes("--list") || flags.includes("-l")

  if (!nonInteractive) {
    throw new Error("interactive daemon RPC mode is not implemented")
  }

  try {
    const rows = await dependencies.rpc.request<RpcSessionRow[]>("list", { project: filterProject })
    dependencies.stdout(renderList(sortForListing(rows.map(sessionFromRpc)), filterProject))
    return 0
  } catch (error) {
    if (error instanceof DaemonUnavailableError) {
      dependencies.stderr("sessions-track: reconciler daemon unavailable\n")
      return 1
    }
    throw error
  }
}
