# opencode-session-tracker

OpenCode plugin to track and manage session states (open/stash/closed/reopen).

## Why

When working with multiple parallel sessions, it's hard to know which ones are pending after a system restart. This plugin automatically tracks each session's state and provides a three-tier organization:

- **Active** (open/reopen): Current work requiring immediate attention
- **Stashed**: Work intentionally paused but not abandoned (e.g., waiting for external input, blocked, or lower priority)
- **Closed**: Completed or abandoned work

This distinction between "stashed" and "closed" is important: closing a session signals completion or abandonment, while stashing signals temporary pause with intent to resume. The visual separation helps with mental context switching and prevents accidentally losing track of paused work.

## Components

| File | Purpose |
|------|---------|
| `plugin.ts` | Plugin with automatic hooks + custom tool |
| `bin/sessions-track` | Interactive CLI with fzf-style navigation |
| `bin/lib/core.ts` | Pure business logic (filtering, navigation, state) |
| `bin/lib/ui.ts` | Rendering and formatting |
| `bin/lib/db.ts` | Database operations |
| `bin/lib/types.ts` | TypeScript types |
| `bin/lib/*.test.ts` | Test suites (59 tests) |
| `~/.local/share/opencode/session-tracker.db` | SQLite database (auto-created) |

## Environment / Requirements

**Runtime:** Bun only. The plugin uses `bun:sqlite` and `Bun.spawnSync`, which are Bun
native APIs unavailable in Node.js or browser runtimes. Bun ≥ 1.0 is required.

**Optional system tools:** `i3`, `kitty`, `polybar`, and `xdotool` are **not required**.
Without them the tracker works perfectly — sessions are tracked with `open`, `stash`, and
`closed` states. The optional tools add context columns to the database (`workspace_i3`,
`i3_mark`, `kitty_pid`, `branch`), which are used by polybar integrations and workspace-jump
scripts. All optional calls are wrapped in try/catch; missing tools degrade silently without
errors or crashes.

**Opt-in diagnostics:** Set `OC_SESSION_DEBUG=1` before starting OpenCode to append plugin
diagnostics to `/tmp/session-diag.log`. Diagnostics are disabled by default and are not stored
in the session database.

**Launcher autodetection (`bin/st`):** The `st` wrapper detects whether `op` (a custom
OpenCode launcher) is available in your PATH. If it is, `op` is used to reopen sessions;
otherwise it falls back to `opencode`. You can override this explicitly:

```bash
export SESSIONS_TRACK_LAUNCHER=opencode   # always use plain opencode
export SESSIONS_TRACK_LAUNCHER=op         # always use op
```

This is useful if you have the 1Password CLI (`op`) installed, which uses the same binary
name but is unrelated.

## Installation

### From GitHub

```bash
git clone https://github.com/Ithril-Laydec/opencode-session-tracker
cd opencode-session-tracker
bun install
```

Then follow the steps below to link the plugin and CLI into your environment.

### Setup

1. **Link the plugin** to your OpenCode plugins directory:

```bash
ln -s "$PWD/plugin.ts" ~/.config/opencode/plugins/session-tracker.ts
```

2. **Link the CLI** to your PATH (pick one):

```bash
# Full wrapper (st → sessions-track → opencode, recommended)
ln -s "$PWD/bin/st" ~/.local/bin/st

# Or link the raw CLI directly (no launcher integration)
ln -s "$PWD/bin/sessions-track" ~/.local/bin/sessions-track
```

3. **Install the plugin dependency** in your OpenCode config directory.

Add `@opencode-ai/plugin` to `~/.config/opencode/package.json`:

```json
{
  "dependencies": {
    "@opencode-ai/plugin": "1.1.60"
  }
}
```

OpenCode will run `bun install` at startup.

## Usage

### Interactive CLI

```bash
st                      # Current directory only (default)
st --all                # All projects
st --project ~/work     # Specific project
```

**Controls:**
- `↑/k` `↓/j` — Navigate
- `Tab` — Cycle state (open→stash→closed→reopen→open)
- `Enter` — Open session in its project directory (press Enter or y to confirm)
- `o` — Open session in current directory (press Enter or y to confirm)
- `a` — Toggle between current directory and all projects
- `/` — Search (by title or project, case-insensitive, ESC to exit)
- `r` — Refresh
- `g/G` — Go to top/bottom
- `q` — Quit (Ctrl+C also works)

When the session list is longer than the terminal, the view automatically scrolls to follow the cursor with `↑ N more` / `↓ N more` indicators showing hidden content above/below. This allows navigating large session lists without losing context.

### Non-interactive CLI

```bash
st --list                   # List current directory only (default)
st --list --all             # List all projects
st --list --project ~/work  # List specific project
st close ses_abc            # Close session (partial ID match)
st open ses_abc             # Open session
st reopen ses_abc           # Reopen session
st stash ses_abc            # Stash session
```

### From OpenCode TUI

```
/archive-session    # Close current session and exit OpenCode
/stash-session      # Stash current session and exit OpenCode
```

Both commands update the session state in the database, show a toast notification, and exit OpenCode automatically. This avoids LLM invocation and provides a clean shutdown workflow.

The plugin also registers a `session_tracker` custom tool accessible to the LLM with operations: `list`, `set_status`, `get_status`.

## States

- **open** — Active session (green)
- **stash** — Temporarily paused but not fully closed (blue)
- **closed** — Closed session (gray)
- **reopen** — Reopened after being closed (yellow)

**Auto-reopen:** Sending a message to a closed session automatically changes it to `reopen`.

## Behaviors

**State cycle:** Tab cycles through all states: open → stash → closed → reopen → open. This allows full control over session lifecycle without restrictions.

**Subagent filtering:** Sessions created by subagents (those with `parentID`) are automatically ignored. Only main sessions are tracked, avoiding clutter from temporary agent tasks.

**Real activity timestamps:** `updated_at` only updates on real session activity (messages sent). Manual state changes (Tab, `/archive-session`, `st close`) do not modify the timestamp, preserving the last real interaction time.

**Visual organization:** Sessions are grouped with two dividers:
1. Between active (open/reopen) and stashed sessions
2. Between stashed and closed sessions

This three-tier layout provides quick visual scanning: active work at top, paused work in middle, archived work at bottom.

**Auto-exit on archive/stash:** `/archive-session` and `/stash-session` commands exit OpenCode immediately after updating the session state. This design choice enforces a clean separation: archiving/stashing signals "done for now" and avoids leaving an open session in a closed/stashed state, which would be confusing.

**Alternate screen buffer:** The interactive CLI uses alternate screen buffer (like vim/nvim), so when you quit, your terminal remains clean without leftover session lists.

**Default current-directory view:** The CLI filters to the current directory by default rather than showing all projects. This design choice prioritizes locality: when working inside a project you almost always want that project's sessions, and the directory context keeps the list short and relevant. Use `--all` (or press `a` in interactive mode) to browse sessions across every project. `--current`/`-c` is kept as a no-op alias of the default for backward compatibility.

When showing multiple projects, the project path appears inline (compressed as `~/`) with the current directory highlighted in cyan for quick visual scanning.

## Architecture

The CLI is built with a clean separation of concerns for maintainability and testability:

```
bin/
├── sessions-track        # Entry point (orchestration)
└── lib/
    ├── types.ts          # Shared TypeScript types
    ├── core.ts           # Pure business logic (no I/O)
    ├── core.test.ts      # Unit tests for core
    ├── ui.ts             # Rendering and ANSI formatting
    ├── ui.test.ts        # Unit tests for UI
    ├── db.ts             # Database operations
    └── db.test.ts        # Unit tests for DB
```

**Design principles:**
- **Pure core**: All business logic (filtering, navigation, state management) is pure functions with no side effects
- **Testable**: 59 tests covering core logic, UI formatting, and database operations
- **Type-safe**: Full TypeScript with explicit types for all state
- **Isolated concerns**: Database, UI, and business logic are separate modules

**Key abstractions:**
- `ViewState`: Encapsulates cursor position, search mode, filters, and scroll offset
- `Session`: Type-safe session data from database
- `VisualLine`: Representation of renderable rows (sessions or separators)

This architecture makes it easy to:
- Add new features (e.g., new keybindings, filters)
- Debug issues (isolated, testable functions)
- Refactor safely (comprehensive test coverage)
- Maintain code quality (clear separation of concerns)

## Development

**Run tests:**
```bash
bun test                # Run all tests
bun test --watch        # Watch mode
bun test --coverage     # Coverage report
```

**Test structure:**
- `core.test.ts`: Filtering, navigation, state management (20 tests)
- `ui.test.ts`: Formatting, rendering helpers (15 tests)
- `db.test.ts`: Database queries and updates (11 tests)

All tests use in-memory SQLite databases and don't require any external setup.

**Adding features:**
1. Write tests first (TDD approach)
2. Implement in appropriate module (core/ui/db)
3. Wire up in `sessions-track` entry point
4. Run tests to verify

## Internals

**Plugin hooks:**
- `config` → Injects `/archive-session` and `/stash-session` commands
- `command.execute.before` → Intercepts commands to update session state without calling the LLM, then triggers OpenCode exit via `client.tui.publish()` with `tui.command.execute` event (`app.exit` command)
- `event` → Handles session lifecycle:
  - `session.created` → INSERT with status=open (ignores if parentID exists)
  - `session.updated` → If closed, UPDATE to reopen; updates title (ignores if parentID exists)
  - `session.deleted` → DELETE from tracking (ignores if parentID exists)

**Exit mechanism:** Uses `client.tui.publish({ type: "tui.command.execute", properties: { command: "app.exit" } })` to trigger OpenCode shutdown. This publishes an internal TUI event that the command dispatcher picks up and routes to the registered `app.exit` command handler, which performs a clean exit via `process.exit(0)`.

**DB Schema:**
```sql
CREATE TABLE session_status (
  session_id TEXT PRIMARY KEY,
  project    TEXT NOT NULL,
  title      TEXT,
  status     TEXT CHECK(status IN ('open', 'stash', 'closed', 'reopen')),
  created_at TEXT,
  updated_at TEXT
)
```

**Migration:** The plugin automatically migrates existing databases to add 'stash' to the CHECK constraint on first run.

**Date format:**
- Today: `14:30 (2h ago)`
- Yesterday: `Yesterday 10:20`
- This week: `Mon 14:30`
- Older (same year): `Jan 12`
- Previous year: `Jan 12, 2025`

## Failed experiments

### `/st` command to launch CLI from opencode (detached process)

**Goal:** A `/st` command inside opencode that closes it and opens the session tracker CLI in the same terminal.

**Approach:** Register a `/st` command in the plugin that spawns `sessions-track` as a detached child process (`Bun.spawn` + `proc.unref()`), then exits opencode via `app.exit`.

**Result:** Doesn't work. When opencode exits, the inherited file descriptors (stdin/stdout) become invalid for the child process. The CLI launches but immediately crashes with `EIO: i/o error, read` on the inherited fd. The parent process death corrupts the terminal I/O for the child even with `unref()`.

## License

MIT
