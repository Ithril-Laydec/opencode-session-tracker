# Proposal: Rust Session Reconciler

## Motivation

Replace shared state with Rust ownership for reliable live status, location, and restoration.

## User-Visible Behavior

- Polybar polls the already-materialized daemon snapshot once per second.
- Raw events are the sole semantic input; the plugin uses lossy at-most-one-attempt fire-and-forget delivery with valid sequence gaps, including queue-full, outage, and process-shutdown loss, while daemon arrival order/high-water remains authoritative.
- No event creates no newly live semantic state; missed or reordered OpenCode events are accepted limitations.
- Track workspace/monitor movement; latest real location is preferred for restoration.
- `st` and `sessions-track` preserve current behavior.

## Scope

### In Scope
- A Tokio systemd-user reconciler as sole SQLite/semantic owner; plugins are observers.
- Daemon IPC, event-arrival reduction, atomic snapshots, liveness validation, and consumer cutover.
- **Terminal replacement:** live identity MUST include OpenCode `(boot_id, pid, proc_starttime)`, Kitty `(boot_id, kitty_pid, proc_starttime)`, and session ID; Kitty PID alone is never identity. Dead X immediately leaves Polybar but stays historical; `goodbye` disables X restoration, while unclean loss may retain it. Validated Y in the same Kitty supersedes X: X cannot restore over Y, delayed X cannot alter Y, and Y appears only after binding validation.
- Import only durable old-DB intent: priority, archive/stash/reopen state, profile, cwd, and restore preferences. The retained local title is populated and refreshed only as rollback data; it is never normal query/display authority.
- Title-bearing queries resolve each unique session ID in one read-only batch from
  persisted OpenCode `opencode.db`, not through periodic reconciliation or local
  fallback. Missing source rows are empty titles; unavailable, busy, corrupt, or
  incompatible sources fail the operation with `TITLE_SOURCE_UNAVAILABLE` and
  `OpenCode title source is unavailable`. Paged snapshots resolve once at
  creation and continuations retain those titles without rereading the source.
- At cutover, backfill persisted OpenCode conversations absent from the legacy import: use the earliest legacy-row `created_at` as the deterministic cutoff and include sessions created at or after it. When the legacy DB has no rows or cutoff, historical backfill creates no rows and does not use live-publisher inventories as a cutover source. During normal operation, accepted raw `session.created` and `session.updated` events may materialize available session metadata; they are not historical import authority. Preserve historical/display metadata (ID, title, project/directory/cwd, parent, created/updated times, and cost when available) with safe default intent; backfilled sessions remain inert and are never live, semantically confirmed, restore-eligible, or Polybar-visible merely because they were imported. The legacy DB remains untouched and repeated migration is idempotent.

### Out of Scope
- Legacy semantic timestamps, `terminal_open`, derived state, and other live observations.
- OpenCode sessions older than the legacy cutoff, and a bulk historical import when no cutoff exists.
- Compatibility migration, concurrent legacy access, or new features beyond preserved commands.
- Pull requests; implementation is local, reviewable commits only.

## Capabilities

### New Capabilities
- `session-reconciler`: durable intent, semantic/liveness reconciliation, and snapshot projection.
- `session-observation-publisher`: versioned, bounded one-way plugin observations with publisher/process incarnations.
- `session-tracker-consumers`: daemon-backed `st`, `sessions-track`, restore, and Polybar interfaces.

### Modified Capabilities
None; `openspec/specs/` has no existing capability specs.

## Approach

One Tokio reducer receives bounded NDJSON raw events, serializes materialized SQLite facts before liveness, recomputes only affected roots and descendants on event arrival, and atomically writes an XDG-runtime snapshot. The plugin validates, queues, and attempts each event once without reading publisher replies; failures are dropped. `/proc`/Kitty/i3 validation gates projection only and never confirms semantics. Historical backfill remains non-live. Use `session-reconciler.db`; retain the old DB for rollback/debugging.

## Affected Areas

| Area | Impact | Description |
|---|---|---|
| `src/**`, `Cargo.toml` | New | Reconciler, store, IPC, collectors, service. |
| `plugin.ts`, `bin/**` | Modified | Observation publisher and daemon-backed CLI. |
| `system/{polybar,i3}/**` | Modified | Snapshot consumer and restore/location flow. |

## Delivery, Risks, and Rollback

Use independently green local commits (target 150–250 changed lines including tests); split before an 800-line review batch. Mitigate environment/identity risk with injected adapters, hermetic tests, and conservative unknown state. Roll back by disabling the service and reverting with Git; the untouched legacy DB restores the prior path.

## Success Criteria

- [ ] Only validated live bindings affect a complete, fresh Polybar snapshot; degraded live sessions remain marked, not hidden.
- [ ] Replacement, PID-reuse, liveness-loss, movement, reconciliation, and legacy-intent import tests pass without live-session scripts.
- [ ] No legacy process or script writes the new database; durable restore intent survives daemon/process loss.
- [ ] Migration is idempotent, preserves each post-cutoff persisted conversation missing from legacy import, leaves the legacy DB unchanged, and never promotes a backfilled row without independent validation.
