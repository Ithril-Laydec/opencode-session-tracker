# Contributing

Thank you for considering contributing to opencode-session-tracker!

## Development Setup

1. **Clone the repository:**
   ```bash
   git clone https://github.com/Ithril-Laydec/opencode-session-tracker
   cd opencode-session-tracker
   ```

2. **Install dependencies:**
   ```bash
   bun install
   ```

3. **Run tests:**
   ```bash
   bun test
   ```

4. **Test the CLI locally:**
   ```bash
   ./bin/sessions-track --help
   ```

## Project Structure

See [ARCHITECTURE.md](./ARCHITECTURE.md) for detailed architecture documentation.

```
.
├── plugin.ts              # OpenCode plugin integration
├── bin/
│   ├── sessions-track     # CLI entry point
│   └── lib/
│       ├── types.ts       # TypeScript types
│       ├── core.ts        # Business logic (pure functions)
│       ├── ui.ts          # Rendering and formatting
│       ├── db.ts          # Database operations
│       └── *.test.ts      # Test files
├── package.json
├── README.md
├── ARCHITECTURE.md
└── CONTRIBUTING.md
```

## Development Workflow

### TDD Approach (Recommended)

1. **Write tests first:**
   ```typescript
   // bin/lib/core.test.ts
   test("new feature works", () => {
     const result = newFeature(input)
     expect(result).toBe(expected)
   })
   ```

2. **Run tests (watch mode):**
   ```bash
   bun test --watch
   ```

3. **Implement feature:**
   ```typescript
   // bin/lib/core.ts
   export function newFeature(input: string): string {
     // implementation
   }
   ```

4. **Verify tests pass:**
   ```bash
   bun test
   ```

### Module Guidelines

#### Core Module (`bin/lib/core.ts`)

**Rules:**
- ✅ Pure functions only (no I/O, no side effects)
- ✅ All functions exported and tested
- ✅ Type-safe (explicit types for all parameters/returns)
- ❌ No console.log, no process.exit, no file operations
- ❌ No ANSI codes or formatting

**Example:**
```typescript
// Good: Pure function
export function filterRows(rows: Session[], query: string): Session[] {
  if (!query) return rows
  const q = query.toLowerCase()
  return rows.filter(r => 
    r.title.toLowerCase().includes(q) ||
    r.project.toLowerCase().includes(q)
  )
}

// Bad: Side effects
export function filterRows(rows: Session[], query: string): Session[] {
  console.log("Filtering...") // ❌ Side effect
  return rows.filter(...)
}
```

#### UI Module (`bin/lib/ui.ts`)

**Rules:**
- ✅ Only rendering and formatting functions
- ✅ All ANSI codes centralized here
- ✅ Pure functions (input → string output)
- ❌ No business logic
- ❌ No database access

**Example:**
```typescript
// Good: Pure formatting
export function formatRow(row: Session, minIdLen: number): string {
  const badge = statusBadge(row.status)
  const time = formatTime(row.updated_at)
  return `${badge} ${time} ${row.title}`
}

// Bad: Business logic in UI
export function formatRow(row: Session): string {
  if (shouldShowRow(row)) { // ❌ Business logic
    return ...
  }
}
```

#### DB Module (`bin/lib/db.ts`)

**Rules:**
- ✅ Thin wrapper over SQLite
- ✅ Type-safe queries (return typed data)
- ✅ All queries centralized here
- ❌ No business logic (sorting, filtering in SQL when possible)
- ❌ No UI concerns

**Example:**
```typescript
// Good: Simple query wrapper
export function querySessions(db: Database, project?: string): Session[] {
  if (project) {
    return db.query("SELECT * FROM session_status WHERE project = ?")
      .all(project) as Session[]
  }
  return db.query("SELECT * FROM session_status").all() as Session[]
}

// Bad: Business logic in DB
export function querySessions(db: Database): Session[] {
  const rows = db.query("SELECT * FROM session_status").all()
  return rows.filter(r => r.title.includes("important")) // ❌ Logic
}
```

## Testing

### Test Organization

Each module has its own test file:

- `core.test.ts` - Pure logic tests
- `ui.test.ts` - Formatting tests
- `db.test.ts` - Database tests (in-memory SQLite)

### Writing Tests

#### Core Tests (Pure Functions)

```typescript
import { describe, test, expect } from "bun:test"
import { functionName } from "./core"

describe("functionName", () => {
  test("handles normal case", () => {
    const result = functionName(input)
    expect(result).toBe(expected)
  })

  test("handles edge case", () => {
    const result = functionName(edgeInput)
    expect(result).toBe(edgeExpected)
  })
})
```

#### DB Tests (In-Memory Database)

```typescript
import { beforeEach, test, expect } from "bun:test"
import { Database } from "bun:sqlite"

let db: Database

beforeEach(() => {
  db = new Database(":memory:")
  db.run(`CREATE TABLE session_status (...)`)
  // Insert test data
})

test("queries sessions", () => {
  const sessions = querySessions(db)
  expect(sessions).toHaveLength(expected)
})
```

#### UI Tests (String Output)

```typescript
test("formats time correctly", () => {
  const formatted = formatTime("2024-01-01T10:00:00")
  expect(formatted).toContain("10:00")
})
```

### Running Tests

```bash
# All tests
bun test

# Watch mode (re-run on file change)
bun test --watch

# Coverage report
bun test --coverage

# Specific file
bun test bin/lib/core.test.ts
```

## Adding Features

### Example: Add a new filter option

1. **Add type (if needed):**
   ```typescript
   // bin/lib/types.ts
   export interface FilterOptions {
     project?: string
     status?: SessionStatus  // NEW
   }
   ```

2. **Write test:**
   ```typescript
   // bin/lib/core.test.ts
   test("filters by status", () => {
     const result = filterByStatus(sessions, "open")
     expect(result.every(s => s.status === "open")).toBe(true)
   })
   ```

3. **Implement in core:**
   ```typescript
   // bin/lib/core.ts
   export function filterByStatus(
     rows: Session[],
     status: SessionStatus
   ): Session[] {
     return rows.filter(r => r.status === status)
   }
   ```

4. **Wire up in CLI:**
   ```typescript
   // bin/sessions-track
   if (key === "s") { // status filter key
     const filtered = filterByStatus(rows, "open")
     render(filtered)
   }
   ```

5. **Verify tests pass:**
   ```bash
   bun test
   ```

## Code Style

### TypeScript

- **Explicit types:** All function parameters and return types
- **Const over let:** Use `const` unless reassignment needed
- **Interface over type:** Prefer `interface` for object shapes
- **No `any`:** Use proper types or `unknown`

### Naming Conventions

- **Functions:** camelCase, verb-based (`filterRows`, `updateStatus`)
- **Types:** PascalCase (`Session`, `ViewState`)
- **Constants:** UPPER_SNAKE_CASE for config, camelCase for runtime
- **Files:** kebab-case (`core.test.ts`)

### Comments

- **What over how:** Explain intent, not implementation
- **JSDoc for public API:** Document exported functions
- **Inline for complexity:** Comment complex algorithms

```typescript
/**
 * Filter sessions by search query (case-insensitive)
 * Searches in title and project fields
 */
export function filterRows(rows: Session[], query: string): Session[] {
  if (!query) return rows
  const q = query.toLowerCase()
  return rows.filter(
    r => r.title.toLowerCase().includes(q) ||
         r.project.toLowerCase().includes(q)
  )
}
```

## Commit Messages

Use conventional commits:

```
feat: add status filtering
fix: correct separator calculation after search
test: add edge cases for filterRows
docs: update ARCHITECTURE.md
refactor: extract scroll calculation to core
```

**Format:**
```
<type>: <description>

[optional body]

[optional footer]
```

**Types:**
- `feat`: New feature
- `fix`: Bug fix
- `test`: Test changes
- `docs`: Documentation
- `refactor`: Code refactoring
- `perf`: Performance improvement
- `chore`: Maintenance tasks

## Pull Request Process

1. **Fork the repository**
2. **Create a feature branch:**
   ```bash
   git checkout -b feat/my-feature
   ```

3. **Make changes with tests**
4. **Run tests:**
   ```bash
   bun test
   ```

5. **Commit with conventional commits**
6. **Push to your fork:**
   ```bash
   git push origin feat/my-feature
   ```

7. **Open a Pull Request:**
   - Describe the change
   - Link related issues
   - Include test coverage

8. **Address review feedback**

## Bug Reports

When reporting bugs, include:

1. **Expected behavior**
2. **Actual behavior**
3. **Steps to reproduce**
4. **Environment:**
   - OS (Linux/macOS/Windows)
   - Bun version (`bun --version`)
   - OpenCode version (if plugin-related)

5. **Minimal reproduction (if possible)**

**Example:**
```
**Expected:** Search should show matching sessions
**Actual:** Search shows "16 more" but no results
**Steps:**
1. Open CLI with `st`
2. Press `/` to search
3. Type "test"
4. Press backspace to clear
**Environment:** Linux, Bun 1.2.18
```

## Feature Requests

When requesting features:

1. **Use case:** Why do you need this?
2. **Proposed solution:** How should it work?
3. **Alternatives considered:** Other ways to solve it?
4. **Impact:** Who else would benefit?

## Questions?

- **Architecture:** See [ARCHITECTURE.md](./ARCHITECTURE.md)
- **Usage:** See [README.md](./README.md)
- **Issues:** Open a GitHub issue
- **Discussions:** Use GitHub Discussions

Thank you for contributing! 🎉
