# Session Reconciler Specification

## Purpose

Define sole ownership of durable intent, validated bindings, reconciliation, and projection.

## Requirements

### Requirement: Durable Intent and Historical Metadata

The reconciler MUST solely write its database and projection, separate durable intent from observations, and retain intent after liveness loss. Import MUST preserve exact durable fields: priority, archive/stash/reopen state, profile, cwd, and restore workspace/monitor preferences. It MAY also import historical `title` and `project` solely for CLI listing/filtering; inventories MAY refresh them. `title` and `project` MUST NOT establish liveness, semantics, or restore eligibility. It MUST NOT import legacy tracker `terminal_open`, timestamps, semantic state, live facts, or window/PID data.

#### Scenario: Import a legacy record
- GIVEN a legacy record includes intent, title/project, and live observations
- WHEN the reconciler imports it
- THEN it retains only allowed intent and listing metadata and creates no live, semantic, or restore-eligible binding

#### Scenario: Refresh listing metadata
- GIVEN a validated publisher inventory reports a new title and project
- WHEN the inventory is accepted
- THEN listing/filtering metadata updates without changing liveness, semantics, or restore eligibility

### Requirement: Atomic Unique Live Bindings

The reconciler MUST validate OpenCode and Kitty using `(boot_id, pid, proc_starttime)`; PID alone MUST NOT establish liveness. It MUST allow at most one active binding per Kitty incarnation and per OpenCode incarnation. When validated Y replaces X in the same Kitty, one transaction MUST record X non-live before Y becomes projectable, and MUST reject every subsequent X publisher generation or sequence from all state, including location and restore preference. A clean `goodbye` for its active binding MUST disable restore eligibility but MUST NOT remove a liveness-valid display; a delayed or superseded `goodbye` MUST NOT affect the replacement. A definitive process death or window absence MAY remove a binding immediately.

#### Scenario: Replace a Kitty binding
- GIVEN X is active in a Kitty and Y validates for that Kitty
- WHEN Y is committed
- THEN X is non-live before Y is projectable and only Y is visible

#### Scenario: Delayed superseded publisher
- GIVEN X was superseded by Y
- WHEN an X message with any later generation or sequence arrives
- THEN it changes neither semantic state, location, nor restore preference

#### Scenario: Goodbye does not prove death
- GIVEN an active binding sends clean `goodbye` while its process and window validate
- WHEN the reconciler projects it
- THEN it stays displayed but is not eligible for automatic restore

### Requirement: Semantic and Liveness Reconciliation

Liveness collectors MUST reconcile every second and MUST remove a binding after 30 seconds without successful process-and-window liveness revalidation. Observations are hints; confirmed inventory beats older events, descendants aggregate to roots, and precedence is `permission/question > idle > busy`. Semantic confirmation MUST become degraded 5 seconds after the last successful inventory from its owning live publisher. Degradation MUST retain the last confirmed color, or `unknown` when none, and MUST NOT remove a liveness-valid binding. Failed liveness MUST prevent semantic resurrection.

#### Scenario: Semantic confirmation expires
- GIVEN a liveness-valid binding's owning live publisher has no successful inventory for 5 seconds
- WHEN projection runs
- THEN its last color, or degraded `unknown`, remains displayed with `degraded: true`

#### Scenario: Liveness revalidation expires
- GIVEN a binding has no successful process-and-window revalidation for 30 seconds
- WHEN the next collector tick runs
- THEN the reconciler removes the binding regardless of its semantic state

#### Scenario: Surface descendant permission
- GIVEN a live descendant has a pending permission or question
- WHEN its root is projected from confirmed inventory
- THEN the root color is `permission`

### Requirement: Complete Atomic Snapshot

The reconciler MUST atomically publish `$XDG_RUNTIME_DIR/opencode-session-reconciler/polybar-snapshot.json` after each projection. Schema v1 MUST contain `schema_version`, UUID `daemon_generation`, `revision`, `generated_at_unix_ms`, and a complete non-delta `slots` mapping for every projectable live logical slot; every slot entry MUST contain `color` (`permission`, `idle`, `busy`, or `unknown`) and boolean `degraded`. `revision` MUST change only for a material projection change; each publication MUST refresh `generated_at_unix_ms`. A new daemon generation MUST replace all prior projection state.

#### Scenario: Publish an unchanged projection
- GIVEN no material live-slot state changed
- WHEN the reconciler publishes after a tick
- THEN the full schema-v1 snapshot has the same revision and a newer generation timestamp

#### Scenario: Restart the daemon
- GIVEN readers retained a snapshot from an earlier daemon generation
- WHEN a new generation publishes its first snapshot
- THEN that complete snapshot replaces all reader state from the earlier generation

### Requirement: Persisted OpenCode Historical Backfill

At cutover, the reconciler MUST read the persisted OpenCode SQLite session store and use the earliest legacy `created_at` as an inclusive cutoff. It MUST backfill only persisted sessions absent from legacy whose `created_at` is at or after that cutoff, and MUST ignore older sessions. With no legacy rows, it MUST NOT bulk-import persisted history; accepted live publisher inventories MAY add currently observed sessions only during normal operation and MUST NOT serve as the historical backfill source. Backfilled rows MUST retain only ID, title, project/directory/cwd, parent relationship, authoritative persisted OpenCode `created_at`/`updated_at` as display/history metadata only, available cost metadata, and safe default intent. Those timestamps MUST NOT establish semantic freshness, liveness, semantic confirmation, restore eligibility, or Polybar visibility. If the persisted OpenCode SQLite source is unavailable or unreadable, cutover MUST fail closed atomically, leaving old and new state unchanged and writing no completion marker; a later explicit full retry MUST rerun the whole import. Repeated migration MUST be idempotent, and a legacy row MUST win when both sources have the same ID.

#### Scenario: Backfill at the inclusive cutoff
- GIVEN the earliest legacy `created_at` is C and persisted session S is absent from legacy with `created_at` C
- WHEN cutover runs
- THEN S is backfilled with historical metadata and safe default intent

#### Scenario: Preserve legacy ownership
- GIVEN legacy and persisted OpenCode both contain session ID S
- WHEN cutover runs or is retried
- THEN the legacy row remains authoritative and no duplicate or overwrite is created

#### Scenario: Ignore pre-cutoff history
- GIVEN persisted session S is absent from legacy and predates the earliest legacy `created_at`
- WHEN cutover runs
- THEN S is ignored

#### Scenario: Do not bulk backfill empty legacy
- GIVEN legacy has no rows, persisted history exists, and accepted live inventory observes S
- WHEN normal operation processes that inventory
- THEN persisted history is not bulk-imported and S MAY be added only as currently observed

#### Scenario: Keep backfill non-live
- GIVEN S was backfilled without independent validation
- WHEN liveness, semantic, restore, or Polybar projection is evaluated
- THEN S is not live, semantically confirmed, restore-eligible, or Polybar-visible

#### Scenario: Fail closed and fully retry
- GIVEN the persisted OpenCode SQLite source is unavailable or unreadable
- WHEN cutover runs
- THEN old and new state remain unchanged atomically and no completion marker is written
- AND a later explicit full retry reruns the entire import when the source is available

### Requirement: Recoverable Reply and Snapshot Failures

The reconciler MUST classify per-client reply `BrokenPipe`, connection-reset, connection-aborted, and not-connected failures as recoverable IPC errors and MUST NOT terminate the daemon. IPC reply errors MUST remain distinguishable from snapshot publication errors. A genuine snapshot publication failure MUST retain the prior successfully published snapshot and MUST retry publication on a later projection.

#### Scenario: Client disconnects during a reply
- GIVEN a client disconnects while its reply is written with a `BrokenPipe`, reset, aborted, or not-connected error
- WHEN the reconciler handles that reply failure
- THEN it records a recoverable IPC error and continues serving later clients

#### Scenario: Distinguish publication failure
- GIVEN a snapshot publication fails independently of a client reply
- WHEN the reconciler reports the failure
- THEN it identifies the failure as snapshot publication rather than IPC

#### Scenario: Retry after snapshot failure
- GIVEN a prior snapshot was published and a later publication fails
- WHEN a subsequent projection can be published
- THEN the prior snapshot remains available until the retry succeeds

### Requirement: Bounded Additive RPC Pagination

RPC v1 MUST add `list_page`, `list_priority_page`, `match_prefix_page`, `restore_candidates_page`, and `active_kitty_targets_page` without changing their legacy counterparts. Each page operation MUST use an immutable cursor snapshot, default to 100 rows, accept at most 250 rows, and encode a reply no larger than 65,536 bytes. The daemon MUST return `row-too-large` when one row cannot fit, `response-too-large` when a reply cannot fit, and `snapshot-expired` when a cursor's snapshot is unavailable. Cursor snapshots MUST use a bounded registry and TTL; expiry, eviction, and daemon restart MUST invalidate affected cursors. Capability metadata MUST advertise v1 pagination, the page operations, limits, and encoded-reply limit. Legacy operations MUST succeed only when their complete reply fits the same limit.

#### Scenario: Page a stable result set
- GIVEN a client starts `list_page` with no cursor and later data changes
- WHEN it requests the next page with the returned cursor
- THEN it receives the next rows from the immutable initial snapshot

#### Scenario: Reject an unavailable cursor
- GIVEN a cursor snapshot expired, was evicted, or the daemon restarted
- WHEN a client requests its next page
- THEN the daemon returns `snapshot-expired`

#### Scenario: Enforce reply bounds
- GIVEN a requested page contains an oversized row or cannot encode within 65,536 bytes
- WHEN the daemon forms the reply
- THEN it returns `row-too-large` or `response-too-large` respectively
