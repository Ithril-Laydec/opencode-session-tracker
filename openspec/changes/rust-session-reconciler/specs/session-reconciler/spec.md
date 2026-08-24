# Session Reconciler Specification

## Purpose

Define sole ownership of durable intent, validated bindings, reconciliation, and projection.

## Requirements

### Requirement: Historical Parent-Edge Repair and Root Surfaces

Schema-v4 migration MUST preserve a durable parent edge in `intent_session` and
repair existing schema-v3 rows from a read-only, WAL-visible persisted OpenCode
`session` source. The source snapshot MUST be completely read, schema-validated,
and conversion-validated before destination migration begins. One reconciler
`BEGIN IMMEDIATE` transaction MUST then perform the v4 DDL/index changes, exact
`session.id`→`parent_id` updates (including non-null parents absent from the
source), marker write, and schema-version write. Existing intent/display/live
fields MUST remain intact. Missing, unreadable, locked, incompatible, or failed
source reads MUST leave the destination exactly v3 and block actor readiness;
DDL/data/marker failure MUST roll back to v3. A complete v4 startup MUST not
require the source again. Empty title or project MUST never classify a row as a
child or root.

All list, paged-list, priority, restore, jump, and other root-like surfaces MUST
use the durable parent edge consistently. A row with `parent_session_id IS NULL`
is a visible root even when its title/project is empty; every non-null parent
edge is hidden, including titled children and children whose parent is absent.

#### Scenario: Keep an untitled root and hide migrated children
- GIVEN an empty-title root, an empty-title child, and a titled child whose
  persisted parent edge points to an absent parent
- WHEN `st -a` obtains the all-session root listing
- THEN only the root is returned and the fallback label is used only for that
  legitimate root

#### Scenario: Repair exact historical edges atomically
- GIVEN a schema-v3 database with historical rows and a readable persisted
  OpenCode source
- WHEN schema-v4 repair runs
- THEN every matching row receives the source `parent_id`, existing intent and
  display metadata remain unchanged, and a repeated run is a no-op

#### Scenario: Retry after source failure
- GIVEN a schema-v3 database and an unavailable or incompatible source
- WHEN repair runs
- THEN no parent edge or completion marker is written and a later full retry can
  repair the complete graph

### Requirement: Durable Intent and Historical Metadata

The reconciler MUST solely write its database and projection, separate durable intent from observations, and retain intent after liveness loss. Import MUST preserve exact durable fields: priority, archive/stash/reopen state, profile, cwd, and restore workspace/monitor preferences. It MAY also retain local `project` metadata. The `intent_session.title` schema column, its import population, and its refresh from accepted raw `session.created` or `session.updated` events remain unchanged solely for rollback compatibility. Local `title` is non-authoritative and MUST NOT supply a title in a normal title-bearing query result. `title` and `project` MUST NOT establish liveness, semantics, or restore eligibility. It MUST NOT import legacy tracker `terminal_open`, timestamps, semantic state, live facts, or window/PID data.

#### Scenario: Import a legacy record
- GIVEN a legacy record includes intent, title/project, and live observations
- WHEN the reconciler imports it
- THEN it retains allowed intent and local project metadata, retains its local
  title solely for rollback, and creates no live, semantic, or restore-eligible
  binding

#### Scenario: Refresh listing metadata
- GIVEN an accepted raw session-created or session-updated event reports a new title and project
- WHEN the daemon reduces that event
- THEN it retains the local title only for rollback compatibility, without
  reading or using it as fallback in a normal title-bearing query result

### Requirement: Persisted OpenCode Title Authority

Every displayed session title returned by a title-bearing query operation MUST
be resolved from the read-only persisted OpenCode `opencode.db` session source
when that query result is built. The retained local `intent_session.title`
column is non-authoritative and MUST be excluded from normal title-bearing
query results; they MUST NOT read it or use it as fallback. This requirement
MUST NOT be implemented by periodic title reconciliation. It applies only at
query or initial paged-snapshot creation time and applies to `list`, `list_page`,
`match_prefix`, `match_prefix_page`, `session_detail`, `list_priority`,
`list_priority_page`, `set_status`, `set_priority`, `swap_priority`,
`restore_candidates`, and `restore_candidates_page` responses, including every
`SessionRow` and `RestoreCandidate` nested in them.

For one title-bearing operation, the reconciler MUST collect the operation's
session IDs, deduplicate them, and resolve all unique IDs in one bounded
read-only source query/transaction. It MUST map that one result back to every
requested row; it MUST NOT issue one source query per row or otherwise perform
N+1 source reads. A source row absent from that batch is an empty title.

When the source is readable and compatible but contains no row for a requested
session ID, the reconciler MUST project that session's title as the empty string.
It MUST NOT fall back to `intent_session.title`; existing consumer rendering
continues to display the empty title as `(untitled)`.

If `opencode.db` is absent, busy or timed out, unreadable or corrupt, or
schema-incompatible, the entire title-bearing operation MUST fail explicitly.
It MUST NOT use `intent_session.title` as a fallback or return a partial
response. It MUST return the stable RPC error code `TITLE_SOURCE_UNAVAILABLE`
with the exact message `OpenCode title source is unavailable`. The error MUST be
bounded and non-sensitive, exposing no database path, title, session data, or
raw SQLite error.

Before constructing a paged cursor snapshot for `list_page`,
`match_prefix_page`, `list_priority_page`, or `restore_candidates_page`, the
reconciler MUST resolve the snapshot's unique session IDs in one batch. This
initial snapshot creation is the only paged request that reads the title source;
cursor continuations MUST read only the stored snapshot and MUST succeed with
its resolved titles if the source later becomes unavailable. The resolved title
values are immutable for every page served by that cursor, even if
`opencode.db` changes. A new operation and its new cursor snapshot MUST resolve
the current source titles.

#### Scenario: Prefer the source title over retained local metadata
- GIVEN `intent_session.title` differs from the persisted OpenCode title for a
  session
- WHEN the reconciler builds a normal title-bearing query result
- THEN it displays the title resolved from the persisted OpenCode source, not
  the retained local column

#### Scenario: Project an empty title for an absent source row
- GIVEN a readable, compatible persisted OpenCode source has no row for a
  requested session ID
- WHEN the reconciler builds a normal title-bearing query result
- THEN it projects an empty title, does not use `intent_session.title`, and the
  consumer renders `(untitled)`

#### Scenario: Fail a title-bearing operation when the source is unavailable
- GIVEN `opencode.db` is absent, busy, timed out, unreadable, corrupt, or
  schema-incompatible
- WHEN the reconciler builds a title-bearing query result
- THEN the entire operation fails with RPC code `TITLE_SOURCE_UNAVAILABLE` and
  message `OpenCode title source is unavailable`, without a local-title fallback
  or partial response

#### Scenario: Keep titles stable within a paged cursor
- GIVEN a paged title-bearing operation has resolved source titles into its
  cursor snapshot
- WHEN `opencode.db` changes a title before a later cursor page is requested
- THEN every page of that cursor retains the resolved title, while a new
  operation resolves the current source title

#### Scenario: Continue a snapshot during a later source outage
- GIVEN a paged operation has created a cursor snapshot with its titles
- WHEN `opencode.db` becomes unavailable before a continuation request
- THEN the continuation reads no title source, returns its stored titles, and
  does not return `TITLE_SOURCE_UNAVAILABLE`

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

The daemon MUST be the sole semantic authority and MUST reduce each accepted raw event on arrival, persist materialized session metadata, parent edge, last status, distinct pending permission-ID and question-ID sets, source high-water sequence, and binding/liveness facts, then atomically update the snapshot. It MUST NOT persist an append-only event log, request or accept complete semantic inventories, use `InventoryDue`, or degrade/reconfirm semantic state by timeout. `session.created`/`updated` upsert metadata and parent without clearing facts; deletion removes/tombstones the node and known descendants. `session.status` accepts only nested `status.type` values `busy`, `retry`, or `idle`; `session.idle` is Idle. `permission.asked` adds `properties.id`; `permission.replied` removes only matching `properties.requestID` when `reply` is `once`, `always`, or `reject`. Internal EventV2 `question.asked` adds `properties.id`; `question.replied`/`question.rejected` remove only matching `properties.requestID`. Unsupported v2 names are rejected. Waiting (either set) > Busy > Idle > Unknown, including across known descendants of a root. The daemon MUST reject malformed, duplicate, and stale local publisher sequences without mutation; its arrival order is authoritative. Child-first, missed, and causally reordered events may remain incomplete. Physical process/window validation remains a separate liveness concern and MUST NOT confirm semantics or request inventory. Before event reduction, pending creation, event-source activation, source high-water advancement, or materialized mutation, the daemon MUST admit the exact publisher id/generation and complete process/session identity against authoritative binding ownership. A source with no prior binding MAY materialize its first event and become pending; a source with a superseded, dead, revoked, or otherwise non-owning binding MUST be dropped nonfatally without mutation. The admission check and reduction/high-water transaction MUST be serialized atomically. A current active or pending source and a genuinely new publisher generation MAY continue normally. A collector result reaching a revoked current candidate remains fatal on `StaleSource` as an invariant signal. After restart, persisted facts MUST NOT appear newly live until a new event/source activation; clean goodbye deactivates immediately.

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

### Requirement: EventV2 Boundary Validation and Lossy One-Way Transport

Before enqueueing or invoking actor/store reduction, the reconciler MUST
validate the exact source-backed EventV2 shape. Every relevant
event MUST contain complete valid OpenCode and Kitty process incarnations, a
branded session ID matching the envelope; session
created/updated/deleted MUST use nested `info.id`; status/idle and
permission/question events MUST use nested `sessionID`. Permission IDs MUST use
the source-branded `per` prefix and question IDs the source-branded `que`
prefix; generated IDs are `per_...` and `que_...`. Session IDs use the source
brand `ses` and generated form `ses_...`. Retry status MUST contain numeric
`attempt` and `next` plus string `message`; request/reply arrays and optional
source-backed fields MUST retain their documented types. A malformed event MUST
leave reservation, high-water, materialized state, root cache, revision, and
snapshot unchanged, while a corrected identical sequence MUST succeed.

The publisher MUST perform one bounded connect/write attempt per queued event,
must not read or interpret a publisher reply, and MUST drop failures while
continuing with later events. It MUST retain only a bounded queue/drop-on-full
diagnostic; no acknowledgement, retry, backoff, held-event, rehello, or
publisher observer flow is permitted. RPC request/reply remains unchanged.
The legacy `hello` publisher kind, if parsed for compatibility, MUST be inert:
it MUST NOT create pending bindings, event sources, liveness, restore authority,
projection, or semantic state. New publishers MUST never emit it.

#### Scenario: Reject malformed event before mutation
- GIVEN a valid source has reserved no sequence for event N
- WHEN event N has a mismatched nested session/request ID or malformed status,
  permission, question, session-info, or Kitty incarnation shape
- THEN the boundary rejects it before reservation or actor/store work, all
  durable/in-memory/root/snapshot state remains unchanged, and corrected event N
  is accepted

#### Scenario: Drop without blocking the hook
- GIVEN the daemon is unavailable or a prior send is still pending
- WHEN a hook receives one or more valid events
- THEN the hook returns immediately, each event receives at most one send
  attempt, failures are dropped, and later events continue with their original
  one-time sequence assignments

#### Scenario: Ignore legacy hello
- GIVEN an obsolete legacy `hello` publisher message
- WHEN the daemon parses it
- THEN it drops the message without creating any authority or liveness state

#### Scenario: Drop an event from a superseded binding before reduction
- GIVEN source A activated binding A, source B activated a replacement binding B,
  and source A sends a later event
- WHEN the daemon admits that event
- THEN it drops it nonfatally before pending creation, source high-water,
  event-source, materialized, request, binding, projection, or snapshot mutation

#### Scenario: Admit a first event and a new publisher generation
- GIVEN a source has no prior durable binding, or a new publisher generation B
  replaces generation A
- WHEN a complete event arrives with the source's current process identity
- THEN it materializes before liveness and becomes pending for validation

#### Scenario: Preserve fatal current liveness errors
- GIVEN a current pending candidate reaches `StaleSource` during validation
- WHEN liveness reconciliation handles it
- THEN it propagates the actor/store failure as an invariant signal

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
