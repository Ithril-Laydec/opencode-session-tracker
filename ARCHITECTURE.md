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

## Title projection boundary

For every title-bearing daemon query, the production title resolver is mandatory:
it projects titles at query time from the configured OpenCode database through a
read-only batch lookup. OpenCode is authoritative, so the query collects unique
session IDs and resolves them in one source query rather than issuing N+1
per-row reads.

Paged queries resolve titles before creating their immutable snapshot; cursor
continuations return that resolved snapshot. `intent_session.title` remains
populated for rollback compatibility, but is not part of normal title
projection and cannot be used as a fallback.

## TypeScript runtime graph

| Module | Role |
|---|---|
| `plugin.ts` | Thin OpenCode hook adapter for the publisher and daemon-backed session commands. |
| `publisher.ts` | Bounded, lossy raw-event publisher and process identity. |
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

Publisher identity is the exact session, OpenCode process incarnation, and Kitty
process incarnation. On Linux, the daemon also requires the kernel `SO_PEERCRED`
PID from each accepted Unix connection to equal the claimed OpenCode PID before
the message can reach the actor or store; boot ID, process start time, and Kitty
liveness validation remain separate mandatory checks. A generic OpenCode plugin
`dispose` stops local publication,
drops queued events, and makes one nonblocking protocol-v1 `detach` attempt with
the closed reason `generic_dispose`. Legacy publisher `goodbye` frames remain
decode-compatible and map to `legacy_goodbye`; neither transition proves process
death or disables restoration.

An accepted detach persists a recoverable `detached` binding. Its existing color
remains projectable before `detached_at + 5,000 ms` and is hidden at the exact
deadline. Projection reads the persisted wall-clock deadline directly, while
physical liveness remains monotonic and is collected every second. Only a
definitive collector absence or the 30-second liveness timeout persists `dead`.
Backward wall-clock movement may extend grace conservatively; it must never hide
the binding early.

A fresh publisher's first event and association remain bounded in actor memory
until the collector validates the claimed physical identity; no publisher,
materialized, request, or binding row is written beforehand, and a crash may lose
that one event. Validation performs one SQLite transaction that adopts old
semantic/request state, applies the claimant's first event after adoption,
supersedes the old source, installs the new active owner, records
`publisher_handoff`, and removes obsolete copied semantic rows. Failure rolls the
whole transaction back, leaving the old authority unchanged. Old publisher
high-water and binding tombstones remain only to reject late events. Distinct
OpenCode/Kitty identities sharing one Polybar slot remain independent and are
aggregated by color rank.

The transport intentionally has no ACK, retry, lease, inventory, heartbeat, or
resynchronization. A lost one-attempt detach can therefore leave stale color while
the process remains physically alive and no replacement event arrives. This is an
accepted limitation, not a signal to send terminal Goodbye as a fallback.

Daemon installation, service enablement, and runtime cutover are not automatic
package behavior. Rollout is daemon-first because an old daemon rejects the new
`detach` kind before mutation; publishers must be upgraded only after the v6
daemon is healthy. Schema v6 is one-way: before import can open an existing v4
database, the parent installer creates and verifies a mode-0600 SQLite-backup-API
artifact. Import failure restores that v4 database before any service action;
completed rollback requires services quiesced and `--restore-v4-db` before an old
binary may start. This v6 baseline predates query-time title projection, which
added no migration. The parent installer owns build/install/enable/start actions.
No process action occurs as part of package tests or migration code.

## Verification

- Publisher tests cover raw events, detach disposal, bounded delivery, daemon
  absence, and hook delegation. A shared NDJSON golden proves that the TypeScript
  detach producer decodes at the Rust IPC boundary.
- CLI tests use a fake Unix daemon for compatible listing, fail-closed outages,
  and packed entrypoints.
- The legacy-removal contract rejects tracker writer artifacts and direct runtime
  references while preserving the publisher/RPC package graph.
- Rust tests cover the reducer, schema-v6 lifecycle migration, validated handoff,
  grace deadlines, liveness death, read-only historical backfill, atomic
  retry/rollback, inert historical records, and title projection through injected
  resolvers or temporary OpenCode databases. Tests never use an active OpenCode
  database.
