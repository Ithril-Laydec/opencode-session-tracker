# Session Reconciler Specification

## Purpose

Define sole ownership of durable intent, validated bindings, reconciliation, and projection.

## Requirements

### Requirement: Durable Intent and Historical Metadata

The reconciler MUST solely write its database and projection, separate durable intent from observations, and retain intent after liveness loss. Import MUST preserve exact durable fields: priority, archive/stash/reopen state, profile, cwd, and restore workspace/monitor preferences. It MAY also import historical `title` and `project` solely for CLI listing/filtering; accepted raw `session.created` or `session.updated` metadata MAY refresh them. `title` and `project` MUST NOT establish liveness, semantics, or restore eligibility. It MUST NOT import legacy tracker `terminal_open`, timestamps, semantic state, live facts, or window/PID data.

#### Scenario: Import a legacy record
- GIVEN a legacy record includes intent, title/project, and live observations
- WHEN the reconciler imports it
- THEN it retains only allowed intent and listing metadata and creates no live, semantic, or restore-eligible binding

#### Scenario: Refresh listing metadata
- GIVEN an accepted raw session-created or session-updated event reports a new title and project
- WHEN the daemon reduces that event
- THEN listing/filtering metadata updates without changing liveness, semantics, or restore eligibility

### Requirement: Atomic Unique Live Bindings

The reconciler MUST validate OpenCode and Kitty using `(boot_id, pid, proc_starttime)`; PID alone MUST NOT establish liveness. It MUST allow at most one active binding per Kitty incarnation and per OpenCode incarnation. When validated Y replaces X in the same Kitty, one transaction MUST record X non-live before Y becomes projectable, and MUST reject every subsequent X publisher generation or sequence from all state, including location and restore preference. A clean `goodbye` for its active binding MUST deactivate that source immediately; a delayed or superseded `goodbye` MUST NOT affect the replacement. A definitive process death or window absence MAY remove a binding immediately.

#### Scenario: Replace a Kitty binding
- GIVEN X is active in a Kitty and Y validates for that Kitty
- WHEN Y is committed
- THEN X is non-live before Y is projectable and only Y is visible

#### Scenario: Delayed superseded publisher
- GIVEN X was superseded by Y
- WHEN an X message with any later generation or sequence arrives
- THEN it changes neither semantic state, location, nor restore preference

#### Scenario: Goodbye deactivates a source
- GIVEN an active binding sends clean `goodbye`
- WHEN the reconciler accepts it
- THEN it deactivates the source without treating liveness as semantic confirmation

### Requirement: Event-Arrival Semantic Reduction and Separate Liveness

The daemon MUST be the sole semantic authority and MUST reduce each accepted raw event on arrival, persist materialized session metadata, parent edge, last status, distinct pending permission-ID and question-ID sets, source high-water sequence, and binding/liveness facts, then atomically update the snapshot. It MUST NOT persist an append-only event log, request or accept complete semantic inventories, use `InventoryDue`, or degrade/reconfirm semantic state by timeout. `session.created`/`updated` upsert metadata and parent without clearing facts; deletion removes/tombstones the node and known descendants. `busy`/`retry` are Busy; `idle` and deprecated `session.idle` are Idle. Legacy and v2 permission/question asks add their IDs; replies/rejections remove only their matching IDs. Waiting (either set) > Busy > Idle > Unknown, including across known descendants of a root. The daemon MUST reject duplicate/stale local publisher sequences; its arrival order is authoritative. Child-first, missed, and causally reordered events may remain incomplete. Physical process/window validation remains a separate liveness concern and MUST NOT confirm semantics or request inventory. After restart, persisted facts MUST NOT appear newly live until a new event/source activation; clean goodbye deactivates immediately.

#### Scenario: Resolve one pending request
- GIVEN a root has two pending permission IDs and one pending question ID
- WHEN a reply resolves one permission ID
- THEN the other permission and the question remain Waiting

#### Scenario: Restart without a new event
- GIVEN durable semantic facts survive a daemon restart
- WHEN no new source event has activated the binding
- THEN those facts do not become newly live or Polybar-visible

#### Scenario: Surface descendant permission
- GIVEN a live descendant has a pending permission or question
- WHEN its root is projected from materialized events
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

At cutover, the reconciler MUST read the persisted OpenCode SQLite session store and use the earliest legacy `created_at` as an inclusive cutoff. It MUST backfill only persisted sessions absent from legacy whose `created_at` is at or after that cutoff, and MUST ignore older sessions. With no legacy rows, it MUST NOT bulk-import persisted history; accepted raw `session.created` or `session.updated` events MAY materialize currently observed metadata during normal operation and MUST NOT serve as the historical backfill source. Backfilled rows MUST retain only ID, title, project/directory/cwd, parent relationship, authoritative persisted OpenCode `created_at`/`updated_at` as display/history metadata only, available cost metadata, and safe default intent. Those timestamps MUST NOT establish semantic freshness, liveness, semantic confirmation, restore eligibility, or Polybar visibility. If the persisted OpenCode SQLite source is unavailable or unreadable, cutover MUST fail closed atomically, leaving old and new state unchanged and writing no completion marker; a later explicit full retry MUST rerun the whole import. Repeated migration MUST be idempotent, and a legacy row MUST win when both sources have the same ID.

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
- GIVEN legacy has no rows, persisted history exists, and an accepted raw session-created or session-updated event observes S
- WHEN normal operation reduces that event
- THEN persisted history is not bulk-imported and only event-provided metadata for S MAY be materialized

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
