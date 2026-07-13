# Proposal: Rust Session Reconciler

## Motivation

Replace shared state with Rust ownership for reliable live status, location, and restoration.

## User-Visible Behavior

- Polybar polls a snapshot each second; validated live roots only.
- Events are low latency; reconciliation repairs late, duplicate, reordered, or missing observations.
- Without coherent semantic confirmation, a live session keeps its color with `•` until liveness fails.
- Track workspace/monitor movement; latest real location is preferred for restoration.
- `st` and `sessions-track` preserve current behavior.

## Scope

### In Scope
- A Tokio systemd-user reconciler as sole SQLite/semantic owner; plugins are observers.
- Daemon IPC, atomic snapshots, liveness reconciliation, and consumer cutover.
- **Terminal replacement:** live identity MUST include OpenCode `(boot_id, pid, proc_starttime)`, Kitty `(boot_id, kitty_pid, proc_starttime)`, and session ID; Kitty PID alone is never identity. Dead X immediately leaves Polybar but stays historical; `goodbye` disables X restoration, while unclean loss may retain it. Validated Y in the same Kitty supersedes X: X cannot restore over Y, delayed X cannot alter Y, and Y appears only after binding validation.
- Import only durable old-DB intent: priority, archive/stash/reopen state, profile, cwd, and restore preferences.
- At cutover, backfill persisted OpenCode conversations absent from the legacy import: use the earliest legacy-row `created_at` as the deterministic cutoff and include sessions created at or after it. When the legacy DB has no rows or cutoff, historical backfill creates no rows and does not use live-publisher inventories as a cutover source. After normal startup, independently validated live-publisher inventories may register currently observed sessions through normal operation, not historical import. Preserve historical/display metadata (ID, title, project/directory/cwd, parent, created/updated times, and cost when available) with safe default intent; backfilled sessions are not live, semantically confirmed, restore-eligible, or Polybar-visible until independently validated. The legacy DB remains untouched and repeated migration is idempotent.

### Out of Scope
- Legacy semantic timestamps, `terminal_open`, derived state, and other live observations.
- OpenCode sessions older than the legacy cutoff, and a bulk historical import when no cutoff exists.
- Compatibility migration, concurrent legacy access, or new features beyond preserved commands.
- Pull requests; implementation is local, reviewable commits only.

## Capabilities

### New Capabilities
- `session-reconciler`: durable intent, semantic/liveness reconciliation, and snapshot projection.
- `session-observation-publisher`: versioned, deduplicated plugin observations with publisher/process incarnations.
- `session-tracker-consumers`: daemon-backed `st`, `sessions-track`, restore, and Polybar interfaces.

### Modified Capabilities
None; `openspec/specs/` has no existing capability specs.

## Approach

One Tokio reducer receives bounded NDJSON, serializes SQLite, reconciles `/proc`/Kitty/i3 identity, and atomically writes an XDG-runtime snapshot. During cutover, merge legacy durable intent with persisted OpenCode conversations using the legacy minimum `created_at` cutoff and unique session IDs; mark backfilled-only rows historical and ineligible until normal validation. Use `session-reconciler.db`; retain the old DB for rollback/debugging.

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
