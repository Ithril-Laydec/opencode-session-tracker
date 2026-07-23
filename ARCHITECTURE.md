# Architecture

## Authority boundary

`session-reconciler` is the sole writer of durable session intent, validated
live bindings, semantic state, its SQLite database, and the Polybar snapshot.
The TypeScript package is deliberately outside that authority boundary.

```text
plugin.ts -- bounded publisher + command RPC --> Rust reducer --> reconciler SQLite/snapshot
sessions-track, st -- bounded RPC ------> Rust reducer
```

The plugin observes OpenCode hooks, sends versioned messages through a bounded
publisher transport, and maps `/archive-session` and `/stash-session` to
short-lived daemon RPC mutations. It asks OpenCode to exit only after the daemon
confirms the new durable intent. The CLI renders daemon RPC rows and submits RPC
commands. Neither path reads or writes tracker SQLite state, creates a trigger
file, derives a legacy wait state, or owns terminal-open state.

## TypeScript runtime graph

| Module | Role |
|---|---|
| `plugin.ts` | Thin OpenCode hook adapter for the publisher and daemon-backed session commands. |
| `publisher.ts` | Bounded, lossy publisher queue, inventory collection, and process identity. |
| `bin/sessions-track` | TTY, signal, and launch-file adapter around the daemon CLI flow. |
| `bin/st` | Shell wrapper that preserves the terminal and starts OpenCode after a daemon-approved launch. |
| `bin/lib/rpc.ts` | Short-lived, bounded Unix NDJSON RPC client. |
| `bin/lib/cli.ts` | Command and interactive compatibility flow using RPC only. |
| `bin/lib/{core,ui,types}.ts` | Pure display, navigation, and DTO-mapping compatibility surface. |
| `bin/lib/details.ts` | Separate read-only OpenCode message-detail adapter; not tracker state. |

The npm allowlist ships exactly this runtime graph plus documentation. Package
contract tests pack an isolated archive, execute CLI help, import the plugin,
and reject removed ownership artifacts.

## Historical compatibility boundary

The Rust import module may read the retired `session-tracker.db` only as a
read-only migration source. It imports durable intent, never legacy live facts
such as `terminal_open`, timestamps, derived wait state, process IDs, windows,
rows exist, it imports only sessions at or after the inclusive earliest legacy
creation cutoff. Legacy duplicates win, backfilled rows remain inert, and a
failed source read rolls back the complete cutover import.

The TypeScript package does not participate in that import.

## Lifecycle

Daemon installation, service enablement, and runtime cutover are not automatic
package behavior. The parent installer owns build/install/enable/start actions.
An operator must stop legacy writers before declaring the daemon authoritative,
verify daemon health, then start RPC and snapshot consumers. Rollback reverses
that order and keeps the legacy database untouched.

## Verification

- Publisher tests cover inventory, bounded delivery, reconnect, daemon absence,
  lazy binding, and hook delegation.
- CLI tests use a fake Unix daemon for compatible listing, fail-closed outages,
  and packed entrypoints.
- The legacy-removal contract rejects tracker writer artifacts and direct runtime
  references while preserving the publisher/RPC package graph.
- Rust tests cover the reducer, migrations, read-only historical backfill,
  atomic retry/rollback, and inert historical records.
