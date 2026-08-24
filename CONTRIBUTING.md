# Contributing

## Development setup

```bash
git clone https://github.com/Ithril-Laydec/opencode-session-tracker
cd opencode-session-tracker
bun install
```

The repository has two runtime boundaries:

- TypeScript is a bounded OpenCode observation publisher and daemon-RPC CLI.
- Rust `session-reconciler` owns all tracker state, database writes, backfill, and
  snapshot projection.

Do not add a tracker SQLite wrapper, schema, writer, trigger file, derived
wait-state path, or terminal-open ownership to the TypeScript package.

## Test-first workflow

1. Write a focused failing Bun or Rust test.
2. Implement the smallest behavior that makes it pass.
3. Add a distinct edge case, then refactor with tests green.
4. Run the applicable contract and quality checks.

```bash
bun test
bun run typecheck
bun run test:contract
bun run pack:check

cargo test --locked
cargo fmt --check
cargo clippy --locked -- -D warnings
```

Use fake Unix daemons and temporary SQLite fixtures. Never start a real daemon,
OpenCode, i3, Kitty, Polybar, restore, or workspace script as part of automated
tests.

## Title projection

Daemon title-bearing queries must use the mandatory production resolver to read
the configured OpenCode database read-only. Resolve each operation's unique
session IDs in one batch query, never with N+1 row reads, and resolve paged rows
before creating their snapshots. Keep `intent_session.title` populated only for
rollback compatibility; it is not a query-time title source or fallback.

Tests must inject hermetic resolvers or use temporary OpenCode databases. Never
read an active OpenCode database in tests.

## TypeScript modules

| Area | Rule |
|---|---|
| `publisher.ts` / `plugin.ts` | Publish bounded observations only; hooks must not await transport. |
| `bin/lib/rpc.ts` | Keep daemon calls bounded and fail closed. |
| `bin/lib/{cli,core,ui,types}.ts` | Preserve compatible command/UI behavior; keep core/UI pure where possible. |
| `bin/lib/details.ts` | May use the OpenCode database read-only for message details only. |

## Historical import and cutover

Only the Rust importer may read the old tracker database, and only as a
read-only migration source. It must never restore legacy live facts. Parent
dotfiles own installation and manual cutover; do not automate either from this
package.

## Commit messages

Use conventional commits and keep each local review unit below 800 changed
lines. Include the relevant tests and documentation in the same unit when
practical.
