# Architecture

## Overview

The session tracker is split into two main components:

1. **Plugin** (`plugin.ts`): OpenCode integration with automatic session tracking
2. **CLI** (`bin/sessions-track`): Interactive terminal UI for browsing and managing sessions

## CLI Architecture

### Modular Design

The CLI follows a strict separation of concerns with three core modules:

```
bin/
├── sessions-track        # Entry point - orchestration only
└── lib/
    ├── types.ts          # Type definitions
    ├── core.ts           # Pure business logic
    ├── ui.ts             # Rendering and formatting
    └── db.ts             # Database operations
```

### Module Responsibilities

#### `types.ts` - Type Definitions

Shared TypeScript types used across all modules:

- `Session`: Database row representation
- `SessionStatus`: Union type for valid statuses
- `ViewState`: Interactive mode state (cursor, search, filters)
- `VisualLine`: Renderable line (session or separator)
- `Colors`, `AnsiCodes`: UI constants

#### `core.ts` - Pure Business Logic

**Zero I/O operations.** All functions are pure (deterministic, no side effects):

- `filterRows()`: Search/filter sessions
- `calcSeparators()`: Determine separator positions
- `buildVisualLines()`: Convert sessions to visual lines
- `calcMinIdLen()`: Calculate unique ID prefix length
- `clampCursor()`: Constrain cursor to valid range
- `nextStatus()`: State machine for status cycling
- `updateSearchQuery()`: Search state transitions
- `exitSearchMode()`: Reset search state
- `calculateScrollOffset()`: Scroll position management
- `compressPath()`: Path formatting

**Benefits:**
- Easy to test (no mocking needed)
- Easy to reason about (no hidden state)
- Easy to refactor (clear inputs/outputs)

#### `ui.ts` - Rendering and Formatting

All ANSI codes and visual formatting:

- Color constants (`C`)
- ANSI control codes (`ansi`)
- `statusBadge()`: Status indicators with colors
- `formatTime()`: Relative time formatting
- `formatRow()`: Complete session row rendering
- `renderHeader()`, `renderKeybindings()`, etc: Component rendering

**No business logic.** UI module only transforms data into strings.

#### `db.ts` - Database Operations

All SQLite interactions:

- `getDb()`: Database connection
- `querySessions()`: Fetch sessions with ordering
- `updateSessionStatus()`: Status updates
- `findSessionsByIdPrefix()`: Partial ID matching
- `getSessionById()`: Single session lookup

**Thin wrapper over SQLite.** No business logic, just queries.

#### `sessions-track` - Entry Point

Minimal orchestration code:

1. Parse CLI arguments
2. Initialize database connection
3. Route to appropriate mode (interactive/list/set-status)
4. Handle user input (keyboard events)
5. Call functions from core/ui/db modules

**No business logic or formatting here.** Just glue code.

## Testing Strategy

### Test Structure

Each module has its own test file:

- `core.test.ts`: 33 tests - Pure logic (filtering, navigation, state)
- `ui.test.ts`: 15 tests - Formatting and rendering
- `db.test.ts`: 11 tests - Database operations

**Total: 59 tests, 92 expect() calls**

### Test Approach

#### Core Tests (Pure Functions)

No mocking needed. Tests use simple input/output assertions:

```typescript
test("filters by title (case-insensitive)", () => {
  const result = filterRows(mockSessions, "login")
  expect(result).toHaveLength(1)
  expect(result[0].title).toBe("Feature: Add login")
})
```

#### UI Tests (Formatting)

Tests verify string output without requiring a real terminal:

```typescript
test("renders filtered count when searching", () => {
  const footer = renderFooterCount(10, 3, true)
  expect(footer).toContain("3 of 10 sessions")
})
```

#### DB Tests (In-Memory SQLite)

Each test creates a fresh in-memory database:

```typescript
beforeEach(() => {
  db = new Database(":memory:")
  db.run(`CREATE TABLE session_status (...)`)
})
```

No test pollution, no cleanup needed.

### Bug Reproduction Tests

Tests that specifically reproduce the search filter bug:

```typescript
test("handles filtered results correctly (BUG REPRODUCTION)", () => {
  const filtered = mockSessions.filter(s => s.project.includes("project-a"))
  const lines = buildVisualLines(filtered, true)
  expect(lines).toHaveLength(3) // 2 sessions + 1 separator
})

test("recalculates separators after search cleared (BUG REPRODUCTION)", () => {
  const searchResult = filterRows(mockSessions, "login")
  const linesAfterSearch = buildVisualLines(searchResult, false)
  expect(linesAfterSearch).toHaveLength(1)

  const linesAfterClear = buildVisualLines(mockSessions, true)
  expect(linesAfterClear).toHaveLength(6) // All sessions + separators
})
```

## State Management

### ViewState Type

All interactive mode state is encapsulated in a single object:

```typescript
interface ViewState {
  cursor: number                // Selected row index
  searchMode: boolean           // Whether search is active
  searchQuery: string           // Current search text
  currentFilter: string | null  // Project filter path
  renderScrollOffset: number    // Scroll position
}
```

**Benefits:**
- Easy to serialize/deserialize (future: save state)
- Easy to test (pass state object, get new state)
- Easy to debug (log entire state)
- Immutable updates (functional style)

### State Transitions

State updates use pure functions that return new state:

```typescript
// Bad: Mutation
state.searchQuery = "test"
state.cursor = clamp(state.cursor, 0, filtered.length - 1)

// Good: Immutable update
state = updateSearchQuery(state, "test", filtered.length)
```

## Rendering Pipeline

### Data Flow

```
Database rows
    ↓
filterRows() → Filtered sessions
    ↓
buildVisualLines() → Visual lines (sessions + separators)
    ↓
Calculate scroll offset
    ↓
Slice visible range
    ↓
formatRow() for each visible line
    ↓
Combine into output string
    ↓
Write to terminal
```

### Scroll Management

Iterative convergence algorithm handles scroll indicators:

1. Start with base visible lines (terminal height - header - footer)
2. Calculate scroll position based on cursor
3. Check if scroll indicators are needed (content above/below)
4. If indicators needed, reduce visible lines and recalculate
5. Repeat until indicators stabilize (max 3 iterations)

**Why iterative?** Indicators consume vertical space, which affects how much content is visible, which affects whether indicators are needed. The algorithm converges in ≤3 passes.

## Input Handling

### Mode Stack

```
Normal mode
    ↓ / key
Search mode
    ↓ ESC
Normal mode
    ↓ Enter/o
Confirmation mode
    ↓ y/N
Normal mode (or exit)
```

### Key Processing

Input handling uses early returns for clarity:

```typescript
for await (const chunk of process.stdin) {
  const key = Buffer.from(chunk).toString()

  // Confirmation mode - highest priority
  if (pending) {
    // handle confirmation...
    continue
  }

  // Search mode - second priority
  if (state.searchMode) {
    // handle search input...
    continue
  }

  // Normal mode - default
  // handle navigation...
}
```

## Database Schema

```sql
CREATE TABLE session_status (
  session_id TEXT PRIMARY KEY,
  project    TEXT NOT NULL,
  title      TEXT DEFAULT '',
  status     TEXT DEFAULT 'open' 
    CHECK(status IN ('open', 'closed', 'reopen', 'stash')),
  created_at TEXT DEFAULT (datetime('now')),
  updated_at TEXT DEFAULT (datetime('now'))
)
```

**Design choices:**
- `TEXT` for dates (SQLite datetime functions)
- `CHECK` constraint for status validation
- No foreign keys (standalone database)
- Three indexes on `workspace_i3`, `terminal_open`, and `parent_id` (see "Indexes" below)

## Performance Considerations

### Indexes

Three indexes are defined in `bin/lib/schema.ts` (`INDEXES_SQL`), applied on every startup
via `CREATE INDEX IF NOT EXISTS`:

| Index | Column | Type | Purpose |
|-------|--------|------|---------|
| `idx_workspace` | `workspace_i3` | Regular | Filters sessions by i3 workspace number for context-aware queries |
| `idx_terminal_open` | `terminal_open` | Regular | Filters sessions by terminal open state |
| `idx_parent_id` | `parent_id` | Partial (`WHERE parent_id IS NOT NULL`) | Enables efficient recursive ancestor lookups in the derived `session_state` view |

The partial index on `parent_id` is the most important: the `session_state` view uses a
`WITH RECURSIVE` CTE to detect whether any descendant session is busy/permission. Without
an index on `parent_id`, that CTE would do full scans for every parent. The partial form
keeps the index tight — top-level sessions (`parent_id IS NULL`, the vast majority) are
excluded, so the index only covers child/subagent sessions.

### Rendering Optimization

Only visible lines are formatted:

```typescript
const visibleSlice = visualLines.slice(scrollOffset, scrollOffset + maxVisible)
```

This keeps rendering O(visible lines) instead of O(total sessions).

### Memory Efficiency

All session data loaded into memory (acceptable for small datasets). Future optimization: cursor-based pagination if dataset grows.

## Future Improvements

### Potential Features

- **Session grouping**: Group by project/status
- **Sorting options**: By date, title, project
- **Multi-select**: Bulk status updates
- **Session notes**: Attach notes to sessions
- **Session tags**: Tag sessions for organization
- **Export**: Export session list to JSON/CSV

### Architectural Improvements

- **Configuration**: User-configurable colors, keybindings
- **Plugins**: Hook system for custom actions
- **Persistence**: Save view state (last filter, sort order)
- **Sync**: Share session states across machines

### Testing Improvements

- **Integration tests**: Full CLI flows
- **Property-based testing**: Generate random input sequences
- **Performance tests**: Benchmark with large datasets
- **Snapshot tests**: UI output regression testing

## Plugin Architecture

### Hook System

The plugin leverages OpenCode's event system:

```typescript
export const SessionTracker: Plugin = async ({ directory, client }) => {
  return {
    config: async (config) => { /* inject commands */ },
    "command.execute.before": async (input, output) => { /* intercept */ },
    event: async ({ event }) => { /* handle session lifecycle */ },
    tool: { /* custom MCP tool */ }
  }
}
```

### Event Lifecycle

```
User starts OpenCode
    ↓
session.created event → INSERT into DB
    ↓
User sends messages
    ↓
session.updated event → UPDATE title/timestamp
    ↓
User closes session
    ↓
session.deleted event → DELETE from DB (optional)
```

### Custom Commands

`/archive-session` and `/stash-session` use command interception:

1. User types `/archive-session`
2. `command.execute.before` hook intercepts
3. Update database status
4. Show toast notification
5. Trigger `app.exit` via TUI event
6. Throw error to prevent LLM invocation

**Why throw?** Prevents OpenCode from invoking the LLM for a command that's already handled.

### Derived State Model

`wait_state` (`busy` / `idle` / `permission`) is **never stored**. It is **derived at read
time** from a SQL view. The plugin only writes facts; the view computes everything else.

**Fact columns** (written by `bin/lib/writers.ts`, never computed):

| Column | Written when |
|--------|-------------|
| `last_busy_at` | session status turns busy |
| `last_idle_at` | session becomes idle |
| `last_user_input_at` | a user message is sent (`message.updated`, role=user) |
| `last_permission_at` | a permission request is raised |
| `parent_id` | session is created as a subagent child |

**`session_state` VIEW** (`VIEW_SQL` in `bin/lib/schema.ts`) — single source of truth for
derived state. Never query `session_status.wait_state` directly.

`self_state` precedence (most recent timestamp wins, with one exception):

1. `permission` — `last_permission_at` is non-null and ≥ busy, idle, user input
2. `idle` — `last_idle_at` is non-null, > busy, ≥ user input, **and** older than 3 s
3. `busy` — `last_busy_at` is non-null and ≥ idle, ≥ user input
4. `busy` — `last_idle_at` > busy but within the 3 s grace window (anti-flap)
5. `NULL` — everything else

**Child override:** a parent session with any transitive descendant in `busy` or `permission`
(via `WITH RECURSIVE` on `parent_id`) is reported as `busy`. Safety guard: the descendant
only counts if its `COALESCE(last_busy_at, last_permission_at)` is within the last 15 min,
preventing zombie sessions from locking a parent indefinitely.

**No in-memory state:** there are no child maps, no `setInterval` sweeps, no cached
aggregates. If the plugin reloads, state is fully recalculated from the DB. On startup,
`backfillParentIds()` fills `parent_id` for any pre-existing child sessions that were created
before the plugin knew about the parent relationship.

#### Debugging derived state

```bash
# Recent busy/idle events from the plugin debug log
sqlite3 ~/.local/share/opencode/session-tracker.db \
  "SELECT ts, substr(msg,1,120) FROM _debug_log
   WHERE msg LIKE '%IDLE%' OR msg LIKE '%BUSY%'
   ORDER BY id DESC LIMIT 20"

# Current derived state for open/reopen sessions (read the VIEW, not the table)
sqlite3 ~/.local/share/opencode/session-tracker.db \
  "SELECT session_id, wait_state, terminal_open, priority
   FROM session_state WHERE status IN ('open','reopen')"

# Raw facts for a specific session (to explain an unexpected derived state)
sqlite3 ~/.local/share/opencode/session-tracker.db \
  "SELECT session_id, parent_id,
          last_busy_at, last_idle_at, last_user_input_at, last_permission_at
   FROM session_status WHERE session_id = 'SES_ID'"
```

If a session shows an unexpected state, compare the raw facts in `session_status` against the
`VIEW_SQL` logic in `bin/lib/schema.ts`. The view is the single source of truth; `wait_state`
in `session_status` is a legacy compat column and is never written by current code.

## Design Philosophy

### Separation of Concerns

Each module has a single responsibility:
- **core**: Business logic
- **ui**: Presentation
- **db**: Persistence
- **sessions-track**: Orchestration

### Testability First

Code is structured to be testable:
- Pure functions (core)
- Mockable I/O (db)
- No hidden dependencies

### Progressive Enhancement

Start simple, add features incrementally:
1. Basic list ✓
2. Interactive mode ✓
3. Search ✓
4. Status cycling ✓
5. Project filtering ✓
6. Confirmation prompts ✓
7. Scroll indicators ✓

### Documentation as Code

Types serve as documentation:

```typescript
// Self-documenting interface
interface ViewState {
  cursor: number                // Current selection (0-based index)
  searchMode: boolean           // True when / pressed, false after ESC
  searchQuery: string           // User's search input
  currentFilter: string | null  // Project path or null for all
  renderScrollOffset: number    // Scroll position (0 = top)
}
```

## License

MIT
