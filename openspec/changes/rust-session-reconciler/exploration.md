# Rust reconciler becomes the sole state owner

## Exploration: rust-session-reconciler

Replace the current shared, multi-writer SQLite tracker with a systemd-supervised Rust reconciler. The TypeScript OpenCode plugin becomes a best-effort observation publisher; the daemon owns persistence, liveness validation, derived state, and the complete Polybar snapshot.

> **Superseding architecture correction (event-only):** The inventory/reconciliation proposal below is historical exploration, not an active contract. The plugin forwards original relevant events only and performs no periodic/session/message/permission/question/cost SDK query, confirmation, or daemon-requested semantic resync. The daemon reduces accepted events on arrival into materialized facts; liveness checks remain separate and cannot establish semantics. Child-first, missed, and causally reordered events may remain incomplete by design.

## Superseded Historical Record — Non-Normative (All Remaining Sections)

## Current State

The current implementation is a Bun plugin and CLI sharing `~/.local/share/opencode/session-tracker.db`. `plugin.ts` both receives OpenCode events and writes durable lifecycle intent, semantic timestamps, kitty/i3 liveness, workspace placement, and Polybar invalidation into `session_status`. A SQL view derives `wait_state`; the CLI and dotfiles scripts still write or consume the same database directly.

This confirms the prior investigation: one SQLite model currently mixes four independently changing concerns:

| Concern | Current representation | Failure mode |
|---|---|---|
| Durable intent | `status`, profile, cwd, priority | Confused with whether a terminal is currently live. |
| OpenCode semantics | `last_*_at`, `parent_id`, derived `session_state` | Events can be delayed, duplicated, reordered, or absent. |
| Process/window liveness | `terminal_open`, kitty PID, i3 mark, workspace | Exit handlers miss crashes/SIGKILL; PID-only identity can be reused. |
| UI projection | trigger file plus SQL reads in Polybar | Reader recomputes state and can see partial/stale relationships. |

`plugin.ts` currently resolves a kitty PID to an X11 window through `xdotool search --pid`, finds its actual workspace in `i3-msg -t get_tree`, and assigns `oc_<session-prefix>` marks. This is correct about the non-interchangeability of `KITTY_WINDOW_ID` and the X11 ID, but it is still one of several writers and does not prove process incarnation.

The existing derived-state tests correctly cover timestamp precedence, the three-second idle grace period, recursive child-busy aggregation, and a 15-minute stale-child escape hatch. `bun test && bun run typecheck` currently passes: 221 tests and 396 assertions.

### Local reference validation

| Finding | Evidence | Consequence |
|---|---|---|
| OpenCode offers per-instance session, status, permission, question, children/message APIs and `/event` SSE. | Local OpenCode `groups/{session,permission,question,event}.ts` and handlers. | Useful for reconciliation, but not an atomic multi-instance snapshot. |
| `SessionStatus` is per-instance in-memory state and removes idle entries; its event stream starts with `server.connected`, not a semantic snapshot or replay cursor. | `packages/opencode/src/session/status.ts`, `handlers/event.ts`. | Reconnects must poll a snapshot and events are only latency hints. |
| Session data has `id`, directory, parent ID, and OpenCode workspace ID, but no process incarnation, terminal/client identity, or server-instance ID in `Session.Info`. | `session/session.ts`. | The daemon must establish its own publisher/process identity. |
| SparkType has a single Rust owner, a 0600 Unix socket, stale-socket recovery, systemd supervision, graceful shutdown, snapshot-first SSE, and hermetic fake-engine tests. | Local SparkType `main.rs`, `api/`, `paths.rs`, integration tests. | Reuse these reliability patterns, not its event-only UI contract. |

SparkType cannot be copied literally: its stream has a snapshot on connect, but its state is entirely daemon-owned and transient. Session tracking must retain explicit durable user intent and restore preferences even when no process is live.

## Affected Areas

- `plugin.ts` — replace direct SQLite/i3/Polybar writes with bounded observation publication and initial/periodic semantic inventory.
- `bin/lib/{schema,db,writers,trigger}.ts` — obsolete as ownership moves to Rust; retain only deliberately selected CLI/UI pieces after cutover.
- `bin/sessions-track`, `bin/st` — must stop reading/writing the old mixed model and obtain durable intent from the daemon or a daemon-owned CLI endpoint.
- `Cargo.toml`, `src/**` (new Rust crate) — reconciler actor, SQLite store, process/window collectors, Unix IPC, snapshot writer, tests, and service executable.
- `system/i3/{oc-env.sh,op.sh,oc-restore.sh,oc-jump-next.sh,oc-launch-trio.sh}` — consume daemon-owned intent/liveness and preserve a preferred restore workspace independently from the current resolved workspace.
- `system/polybar/{polybar-session-states.sh,polybar-workspaces-designs.sh}` — replace DB/trigger reads with one-second polling of a complete snapshot.
- `system/{polybar,i3}/tests/**` — retain mocked i3/BATS patterns; change fixtures from SQLite-derived state to snapshot input.
- `system/wm/workspace-sync-lib.sh` — source of the stable logical-slot mapping: `((workspace - 1) % 10) + 1`.

## Recommended Architecture

### Ownership and flow

```text
OpenCode plugins (many processes) -- NDJSON Unix stream --> Rust reconciler (one writer)
                                                           |-- SQLite: intent + observations + liveness
                                                           |-- /proc + kitty + i3 reconciliation
                                                           `-- atomic Polybar snapshot.json

Polybar (1-second polling) -------------------------------> snapshot.json only
Restore CLI/script ----------------------------------------> daemon intent/query API only
```

The reconciler has one state-owning event loop. It accepts publisher observations, schedules a one-second reconciliation tick, calculates a projection, commits state, and atomically replaces the snapshot. Tokio is the runtime; SQLite writes remain serialized by the owner rather than being spread across async tasks.

### 1. Runtime choice

| Approach | Pros | Cons | Effort |
|---|---|---|---|
| Tokio actor plus blocking adapters **(recommended)** | One owner, straightforward timers/UDS/service shutdown; concurrent publishers; `spawn_blocking` isolates SQLite, `/proc`, i3, and xdotool calls. | More types and cancellation discipline than a synchronous loop. | Medium |
| Synchronous poll/event loop | Smaller initial binary and easier sequential traces. | A slow i3/process/API call delays all publishers and the one-second projection; bespoke multiplexing/reconnect code grows quickly. | Medium-High |

Use a bounded command channel into one reducer/store task. Collectors may run concurrently, but they return immutable observations to that task. Do not let handlers hold a database connection or make state decisions.

### 2. Plugin-to-daemon IPC

| Approach | Pros | Cons | Decision |
|---|---|---|---|
| Unix datagram | Natural fire-and-forget semantics. | Bun/Node's standard datagram API is UDP-oriented; Unix datagram support would need a native dependency or helper. No delivery/error framing. | Reject. |
| HTTP over Unix socket | Familiar routing and future CLI surface. | Adds HTTP parser/client complexity to a tiny hot path; Bun Unix-socket fetch support is less direct than `node:net`. | Reserve for the daemon CLI/query API if needed. |
| Length-bounded NDJSON over Unix stream **(recommended)** | `node:net` compatible in Bun, no dependency, simple framing, one observation per short connection, explicit schema/version/reply. | Must set connect/write deadlines and cap line size. | Low-Medium |

The plugin opens a short-lived 0600 Unix stream connection and sends one newline-delimited JSON observation. It never blocks OpenCode: a bounded in-memory queue and timeout may discard observations because reconciliation is authoritative. A reply is only needed for protocol/version errors, not per-event acknowledgement.

Every message includes `schema_version`, `publisher_id` (random per plugin process), monotonically increasing `publisher_seq`, OpenCode PID, PID start time, boot ID, kitty PID/start time when available, directory/profile, and an observation payload. The daemon deduplicates `(publisher_id, publisher_seq)` and treats a restarted publisher as a new source. Message types are `hello`, `event`, `semantic_snapshot`, and `goodbye`; the snapshot is idempotent and supersedes older observations from that publisher.

### 3. SQLite and schema ownership

Use `rusqlite` with the bundled SQLite feature, as SparkType does. The sole writer owns the connection and applies versioned migrations in a transaction; readers use a daemon query endpoint or the generated snapshot, never the database directly.

Create a new daemon database under `$XDG_DATA_HOME/opencode/session-reconciler.db`; do not migrate or import the old `session-tracker.db`. Leave the old file untouched but unused for rollback/debugging. This is a destructive replacement of internals without a compatibility migration.

| Table family | Responsibility | Key invariant |
|---|---|---|
| `intent_session` | User-controlled status, profile, cwd, priority, `preferred_restore_workspace`. | Intent survives process death and is never proof of liveness. |
| `semantic_observation` / `semantic_session` | Session metadata, parent graph, status, pending permission/question, confirmation time/source. | Source observations are idempotent; the reducer computes effective semantics. |
| `process_incarnation` / `live_binding` | OpenCode and kitty identity, window ID/mark, actual workspace, last validated time. | `(boot_id, pid, proc_starttime)` identifies a process incarnation, never PID alone. |
| `projection_revision` | Last material Polybar projection. | Snapshot is derived only; rebuilding it cannot mutate intent. |

### 4. Multiple OpenCode instances and reconciliation

There is no OpenCode cross-instance atomic snapshot or server identity. Treat each plugin process as an untrusted observation source, not as a global authority.

1. The publisher identifies its OpenCode process incarnation and sends event hints immediately.
2. On startup and every second, the daemon enumerates local OpenCode processes from `/proc`; it validates the PID/start-time pair and maps known sessions from command-line `--session` plus publisher observations.
3. Each live publisher periodically sends a complete semantic inventory obtained from its local OpenCode client: session/status, child graph, pending permissions, and pending questions. A failed inventory marks that source unconfirmed; it does not fabricate an idle result.
4. The reducer merges observations by session ID and source incarnation, preferring newest confirmed snapshot over older events. An event cannot resurrect a source whose process identity failed validation.

New sessions without `--session` become bindable when the plugin emits the session-created/updated observation. An unmatched OpenCode process remains unknown and is deliberately omitted from Polybar rather than incorrectly associated with another terminal.

### 5. Process, window, and workspace identity

`kill -0` plus a command name is insufficient because a PID can be reused. Store and validate all of:

- current Linux boot ID (`/proc/sys/kernel/random/boot_id`),
- PID and `/proc/<pid>/stat` start-time ticks for OpenCode and kitty,
- expected executable/comm, with a failed read treated as not live,
- the X11 window resolved from `xdotool search --pid <kitty-pid>`, and
- the i3 tree's `node.window`, workspace number, and re-applied `oc_<session>` mark.

Hibernation preserves the boot ID and process start time, so valid processes remain live after resume. Reboot/crash changes or removes the identity and cannot be mistaken for the old process. On every reconciliation, actual workspace is read from the live window; it MUST NOT overwrite `preferred_restore_workspace`. The latter is durable intent used only by restore, while the former is a current liveness observation.

The existing logical slot model remains unchanged: workspace 3 and 13 both map to slot 3. Restore launches to the preferred real workspace; Polybar aggregates live sessions by logical slot. The daemon must expose both fields so a moved window is displayed in its real slot without silently changing the user's next restore target.

### 6. Semantic aggregation and precedence

Store a root/child graph from OpenCode's `parentID`; project only root sessions. For each live root, traverse live descendants:

1. Any pending `question` or `permission` on the root or a descendant yields `permission` (yellow).
2. Otherwise any confirmed busy/retry state yields `busy` (red).
3. Otherwise a confirmed root-and-descendant completion yields `idle` (green).
4. Missing, conflicting, or expired confirmation is **unknown/degraded**, never silently idle or busy.

This makes a subagent request actionable at the visible root and fixes the current weaker behavior where descendant permission only forces parent `busy`. `question.asked` and `question.v2.asked` are equivalent to a pending permission for projection purposes; their corresponding list APIs clear the state during snapshot reconciliation.

### 7. Polybar snapshot contract

The reconciler writes `$XDG_RUNTIME_DIR/opencode-session-reconciler/polybar-snapshot.json` by write-to-temp, `fsync`, rename, and directory `fsync`. It updates `generated_at_ms` every reconciliation and increments `revision` only for a material projection change. Polybar polls once per second, parses a complete file, and renders from that one value; it performs no SQL query, trigger wait, delta folding, or i3/session reconciliation.

```json
{
  "schema_version": 1,
  "revision": 42,
  "generated_at_ms": 1783852800000,
  "slots": {
    "3": { "color": "permission", "degraded": false },
    "5": { "color": "idle", "degraded": true }
  }
}
```

Only live bindings participate. For a temporary source/reconciliation failure, keep the last confirmed color and set `degraded: true`, which Polybar renders as a visible `•`. At 30 seconds since the last confirmation, remove the session from the projection; if it was the last session for a slot, remove that slot. A snapshot older than a small reader TTL (for example three seconds) is treated as empty, preventing a dead daemon from displaying stale sessions forever. Slot aggregation keeps the existing attention-first order: `permission > idle > busy`; a degraded marker is added if any winning/participating live session is degraded.

### 8. Service lifecycle and recovery

Install `session-reconciler.service` as a systemd **user** service with `Type=simple`, `Restart=on-failure`, `RestartSec=2`, `After=graphical-session.target`, and `PartOf=graphical-session.target`. It runs the foreground daemon; it must not invoke a self-daemonizing command.

- Runtime socket and PID/lock live in a mode-0700 XDG runtime directory; durable DB lives under XDG data.
- Bind the socket once as the ownership lock. On `EADDRINUSE`, first prove a responding daemon; only then remove an orphaned socket and retry once.
- Graceful SIGTERM stops accepting publishers, finishes/rolls back the current SQLite transaction, writes the final empty-or-current snapshot according to validated liveness, closes the listener, and removes the socket.
- On resume, an overdue timer triggers an immediate full process/window/API reconciliation before the next projection. A hibernated service is not a process death.
- Crash/SIGKILL recovery relies on process-incarnation validation and stale-socket recovery, never on plugin exit handlers.

### 9. Test strategy

Follow strict RED-GREEN-REFACTOR. Do not execute i3, kitty, restore, or workspace scripts against the live session.

| Layer | Tests |
|---|---|
| Rust reducer | Fake clock and table-driven tests for duplicate/reordered/missing events, snapshots, precedence, 30-second degradation/hide, and root aggregation. |
| SQLite | Temporary/in-memory databases for migrations, single-writer transactions, durable intent preservation, and projection revisions. |
| Reconciler adapters | Traits/fakes for `/proc`, boot ID, i3 tree, xdotool, and OpenCode inventories; PID reuse, hibernation continuity, and vanished windows. |
| IPC | Tempdir Unix-stream integration tests for framing, max size, timeout, reconnect, dedupe, and stale socket recovery. |
| Plugin | Bun unit tests for observation encoding and bounded failure behavior; no direct DB/i3 tests after cutover. |
| Polybar/i3 | BATS fixtures plus mocked `i3-msg`; snapshot parser/render tests and restore-plan tests. Existing `system/wm` patterns already separate pure calculations from IPC. |

Manual verification is limited to a user-approved graphical-session smoke test after automated tests pass.

## Approaches

1. **Tokio reconciler with Unix-stream publisher and absolute snapshot** — a single Rust actor owns SQLite, liveness reconciliation, and projection; plugins only publish observations.
   - Pros: Meets every confirmed reliability requirement; corrects event loss/reordering; creates a testable ownership boundary; keeps Polybar stateless.
   - Cons: New Rust crate and coordinated cutover across plugin, i3 scripts, and Polybar.
   - Effort: High.

2. **Keep Bun/SQLite and add a periodic TypeScript reconciler** — retain the current model and repair it with polling.
   - Pros: Smaller immediate rewrite; existing Bun tests and CLI remain nearby.
   - Cons: Preserves multi-writer ownership, direct script writes, PID-only risk, and plugin lifecycle coupling; cannot cleanly satisfy the sole-writer decision.
   - Effort: Medium-High.

3. **SparkType-style event-stream daemon without durable-state separation** — publish snapshots/events and let a reconnecting consumer derive display state.
   - Pros: Proven local SSE/service patterns and low-latency updates.
   - Cons: Loses restore intent and turns historical/live ambiguity into a UI bug; event streams have no replay guarantee.
   - Effort: Medium.

## Recommendation

Adopt approach 1: a Tokio-based, single-writer Rust reconciler using `rusqlite`, a bounded NDJSON Unix-stream publisher, periodic full reconciliation, and an atomically replaced Polybar snapshot. Keep durable restore intent separate from observed semantic state and from validated runtime/window liveness. This uses SparkType's strongest patterns—single owner, socket lifecycle, snapshot-first consumers, and hermetic adapters—without incorrectly discarding session-specific durability.

### Reviewable local commit slices

The full destructive replacement cannot credibly be reviewed as one ≤800-line diff. Treat 800 lines as a review-batch guard, not as permission to create an oversized commit. Use independently green local commits, each aiming for 150–250 changed lines including tests:

1. `feat(reconciler): add pure domain reducer and degradation tests`
2. `feat(reconciler): persist intent and atomic snapshot projection`
3. `feat(reconciler): reconcile process incarnations and i3 bindings`
4. `feat(plugin): publish bounded semantic observations to the daemon`
5. `feat(polybar): poll reconciler snapshot and render degraded slots`
6. `feat(restore): query preferred restore workspace through reconciler`
7. `chore(service): supervise reconciler and remove legacy ownership paths`

Each slice includes its tests and is reversible without an unrelated revert. If the cutover plus deletion exceeds 800 lines, make the deletion a separately reviewed, green commit after the new path is proven; do not hide it in the functional slice.

## Risks

- The OpenCode plugin/API cannot identify a terminal client or give an atomic cross-instance snapshot. The design reduces this with publisher/process incarnations and reconciliation, but cannot infer an unknown instance's selected session before an event or `--session` binding appears.
- `/proc`, X11, kitty, and i3 are environment integrations. They need injected adapters and fixture-driven tests; live-session execution is prohibited during automated work.
- A complete cutover touches the standalone plugin and dotfiles consumers. Leaving any legacy direct DB writer or reader would violate the single-owner invariant.
- `preferred_restore_workspace` semantics must be explicitly accepted in the later spec: it intentionally differs from the actual workspace after a user moves a live window.
- The 30-second degradation deadline must use daemon receipt/confirmation time, not untrusted publisher wall-clock time.

## Ready for Proposal

Yes. The proposal should state the destructive cutover boundary, new XDG paths, sole-writer invariant, liveness identity contract, snapshot schema/TTL, and the staged local-commit delivery plan. It should explicitly exclude migration of the legacy tracker database and prohibit legacy scripts from writing the new database.
