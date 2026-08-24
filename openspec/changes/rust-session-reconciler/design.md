# Design: Rust Session Reconciler

## Technical Approach

`session-reconciler` is a foreground Tokio systemd-user daemon and the only
writer of `$XDG_DATA_HOME/opencode/session-reconciler.db` and the Polybar
snapshot. The Bun plugin becomes a lossy observation publisher. `st`,
`sessions-track`, restore, jump, and Polybar consume daemon RPC or its complete
snapshot; they never open either tracker database. This deliberately replaces,
rather than evolves, the mixed legacy ownership model.

> **Active superseding decision — lossy fire-and-forget events:** Inventory, `InventoryDue`, daemon-to-plugin semantic requests, semantic confirmation/degradation timers, and plugin SDK session/status/messages/permission/question/cost reads in the historical design below are obsolete. The plugin validates and extracts each relevant raw event, assigns its sequence once, enqueues it without waiting for a daemon acknowledgement, and makes at most one bounded connect/write attempt; queue-full, outage, write failure, reorder, and process-shutdown loss are accepted. The daemon serially reduces accepted events on arrival, persists materialized metadata/parent/status/pending request IDs/source high-water/binding data, recomputes only affected roots and descendants, and atomically updates the snapshot. Physical liveness gates projection, not materialization. On restart, the next event reactivates persisted semantics; legacy hello is inert; clean goodbye is one-way and best effort.

### Event-only semantic contract

| Input | Reducer effect |
|---|---|
| `session.created` / `session.updated` | Upsert available metadata and `parentID`; retain semantic facts. |
| `session.deleted` | Remove/tombstone the node and known descendants; recompute its root. |
| `session.status` (`busy`/`retry`, `idle`) or `session.idle` | Set Busy or Idle. |
| `permission.asked` | Add `properties.id` to the session's pending permission set. |
| `permission.replied` | Remove only `properties.requestID` when `reply` is `once`, `always`, or `reject`. |
| `question.asked` | Add only `properties.id` to the session's distinct pending question set. |
| `question.replied` / `question.rejected` | Remove only `properties.requestID` from the question set. |

Waiting (either pending set) > Busy > Idle > Unknown per node and across each known root/descendant graph. `message.updated` is not semantic; metadata/cost may be used only when already present in a forwarded event. The daemon accepts only newer local publisher sequence numbers; its arrival order is authoritative. Public SDK unions may omit the internal EventV2 question events; the EventV2 bridge forwards them to plugin hooks as raw `{ id, type, properties }` payloads. No periodic repair, timeout/reconfirmation, or inventory replacement compensates for missed events.

### Query-time title resolver

This is a display-only query boundary, not semantic reconciliation. For every
title-bearing RPC operation, the actor first builds its durable result rows,
collects their session IDs, deduplicates those IDs, and invokes one bounded
read-only `opencode.db` resolver transaction for that unique batch. The resolver
returns source titles keyed by session ID; the actor maps them back to all rows,
using `""` when a readable compatible source has no matching row. It never reads
`intent_session.title` for a normal query and never queries per row: N+1 source
reads are prohibited. The retained local title remains rollback-only data.

The resolver opens the persisted source read-only with a bounded busy timeout,
validates the expected schema, and returns exactly
`TITLE_SOURCE_UNAVAILABLE` / `OpenCode title source is unavailable` for an
absent, busy/timed-out, unreadable, corrupt, or incompatible source. That
bounded error contains no path, SQLite diagnostic, title, or session data. The
CLI surfaces the exact message and no partial result is returned.

For a paged operation, only the request that creates its immutable cursor
snapshot invokes the resolver, once for the snapshot's unique IDs. Continuation
requests read only the stored resolved DTO snapshot: they retain those titles
and remain valid if the title source later fails. A new paged operation resolves
again. No periodic title reconciliation is scheduled. This query-time read
neither requests nor accepts inventories, changes event-derived semantics,
creates liveness, or repairs missed events.

## Superseded Historical Record — Non-Normative (All Remaining Sections)

```text
plugin publishers -- publisher NDJSON --> IPC tasks --\
CLI/restore/jump -- request NDJSON --> IPC tasks ----> reducer actor --> SQLite
                                                       |       |             |
/proc + kitty/X11 + i3 collectors --------------------/       +--> snapshot -+-> Polybar
```

The existing TypeScript pure UI/core functions remain the compatibility surface;
the old `bun:sqlite` modules, SQL view, and trigger are not retained as a
fallback. The 800 changed-line limit applies to implementation review batches,
not this design.

## Decisions

| Area | Choice | Rejected / rationale |
|---|---|---|
| Ownership | One `Reducer` Tokio task owns the sole `rusqlite::Connection`, all durable transitions, and snapshot projection. | Handler-owned connections or a pool recreate multi-writer ordering races. |
| Time | Actor `Instant` receipt/validation times control 2s/5s/30s rules; UTC wall time is metadata and the cross-process snapshot freshness clock. | Publisher times and SQLite `now` are untrusted for liveness. |
| Semantics | Complete accepted inventories are confirmation; events are hints only. | Events cannot safely repair lost, delayed, or reordered semantic state. |
| Desktop truth | `/proc` incarnation + a unique visible Kitty X11 window in the i3 tree is required. | PID, `KITTY_WINDOW_ID`, focus, or a mark alone can be reused/wrong. |
| Reader contract | A complete atomic snapshot is the only Polybar state input; RPC is the only command/query input. | Trigger files, SQL reads, and reader-side delta folding expose partial/stale state. |
| Import | One read-only, transactional, idempotent import copies durable intent plus optional historical display metadata. | Importing legacy live facts would resurrect stale state. |
| Display metadata | `title`, `project`, `branch`, and `cost` are non-authoritative historical/display fields. Current publisher inventories may replace them idempotently; none is proof of liveness, semantic state, or restore eligibility. | Treating a displayed value, especially cost, as a live fact would bypass validated association and inventory rules. |
| Priority-manager | Replace the enabled parent TUI plugin with a thin daemon-RPC consumer. | Its current direct legacy SQLite read/write is an additional authority and cannot coexist with daemon sole ownership. |
| Delivery | New code is staged disabled, then one runtime cutover stops legacy writers before the daemon is started. | Concurrent “temporary” authorities invalidate the sole-writer guarantee. |

## Runtime Modules and Sole-Writer Rule

The nested repository adds `Cargo.toml` and `src/`:

| Module | Responsibility |
|---|---|
| `main`, `config`, `service` | XDG paths, process startup/shutdown, systemd-facing configuration. |
| `actor` | `Command` reducer, timers, state machine, transaction boundaries, projection scheduling. |
| `domain` | Pure association, semantic aggregation, precedence, snapshot-diff, and clock logic. |
| `store`, `migration`, `import` | `rusqlite` DDL/migrations/import; callable only by `actor`. |
| `ipc` | Unix listener, bounded framing, publisher and request decoding/replies; no state decisions. |
| `collectors` | Traits plus Linux `/proc`, X11/xdotool, and i3 implementations returning immutable reports. |
| `snapshot` | Canonical JSON serialization and atomic replacement. |
| `rpc` | Request/response DTOs shared by CLI and parent-script clients. |

`main` creates `mpsc::channel::<Command>(1024)`. Each IPC connection and each
collector task can only `try_send` a parsed immutable command; it cannot hold a
database connection. The reducer is the only task that calls `Store`, changes
in-memory state, allocates association generations, invokes a write
transaction, or writes a snapshot. Blocking SQLite and collector calls run via
`spawn_blocking`; their results re-enter the reducer as commands. A full actor
queue receives an immediate `QUEUE_FULL` reply for request traffic and drops
best-effort publisher traffic. No hidden writer, trigger, or debug table is
permitted.

### EventV2 validation and observation safety

`PublisherEnvelope::validate` is the shared production boundary and runs before
enqueue/actor mutation. Every self-contained event and binding-bearing goodbye
requires a complete Kitty incarnation; a missing or malformed Kitty identity
is an external-invalid lossy drop. It validates the exact source-backed EventV2
shape,
requires every event session ID to match the envelope, checks nested session
info/status/request/reply fields, and validates branded `ses`, `per`, and `que`
IDs. A rejected envelope cannot advance gate high-water, reserve a sequence,
reach the actor/store, materialize state, or affect snapshots. The actor retains
semantic validation as defense in depth for direct command tests.

Event admission is performed inside the actor-owned immediate SQLite
transaction before publisher-source creation, high-water advancement, or
semantic reduction. The transaction checks whether the exact publisher
id/generation and complete process/session identity owns an active binding. A
source with no prior binding is admitted as a legitimate first event; a source
with any prior binding but no exact active ownership is rejected as stale
external input. Because the actor is the sole connection owner, admission and
reduction are serialized with no check-to-mutation gap. Rejection returns the
existing nonfatal `StaleSource` publisher outcome and leaves pending state,
source high-water, event-source/materialized/request rows, binding/location,
projection, revision, and snapshot material unchanged. A new publisher
generation has no prior binding and may establish a new pending association;
current candidate liveness `StaleSource` remains fatal.

The temporary runtime observer and its attestation/source-linkage machinery are
removed. The compatible OpenCode 1.18 event matrix remains pinned in the
fixture only as source-shape evidence; it is not a runtime binary claim.

## Publisher IPC Contract

**Paths and permissions.** The daemon creates
`$XDG_RUNTIME_DIR/opencode-session-reconciler` mode `0700`, binds
`reconciler.sock` mode `0600`, and uses that socket for publishers and RPC.
The listener is local-user only; the path is never placed under `$HOME` or
committed. Stale recovery is specified below.

**Framing and limits.** Protocol v1 is UTF-8 NDJSON: exactly one JSON object
terminated by `\n` per short-lived connection. A line, including newline, is at
most **65,536 bytes**; oversized input is drained/closed without allocating an
unbounded buffer. Publisher connect, write, and reply deadlines are respectively
**100 ms, 100 ms, and 150 ms**. The plugin owns a 128-item non-blocking queue:
event enqueue uses `trySend` and drops on full; a pending inventory is coalesced
to the newest one rather than dropped. A background sender performs I/O; an
OpenCode hook never awaits it. Reconnect sends `hello` then a complete inventory
before subsequent event hints.

Every publisher process generates UUIDv4 `publisher_id` and UUIDv4
`publisher_generation` once at plugin initialization; a restart generates both
again. `publisher_seq` is an unsigned decimal integer beginning at 1 and
strictly increasing within that `(id,generation)`. The daemon deduplicates the
tuple and records the greatest accepted sequence. It never trusts a publisher
wall timestamp.

```json
{
  "v": 1,
  "kind": "hello|event|inventory|goodbye",
  "request_id": "UUIDv4",
  "publisher": {"id": "UUIDv4", "generation": "UUIDv4", "seq": 17},
  "opencode": {"boot_id": "UUID", "pid": 123, "starttime_ticks": 456},
  "kitty": {"boot_id": "UUID", "pid": 456, "starttime_ticks": 789},
  "session_id": "ses_...",
  "profile": "personal",
  "cwd": "/absolute/path",
  "payload": {}
}
```

`kitty` is nullable only for an unbound publisher; it cannot create a binding.
`hello` has an empty payload. `event.payload` is
`{"name": "session.created|session.updated|session.deleted|session.status|session.idle|permission.asked|permission.replied|question.asked|question.replied|question.rejected", "session_id": "ses_..."}`
and is recorded only as a deduplicated hint that requests an inventory.
`inventory.payload` is:

```json
{
  "sessions": [{"id":"ses_...","parent_id":null,"status":"idle|busy|retry|other",
                 "title":"...","project":"/absolute/path","cwd":"/absolute/path",
                 "branch":"main","cost":1.23}],
  "pending_permissions": ["ses_..."],
  "pending_questions": ["ses_..."]
}
```

It replaces all semantic rows for that publisher generation in one reducer
transaction and is the only semantic confirmation. It is sent at startup, after
every successful reconnect, and every **2 seconds** while alive. `goodbye` has
`{"disable_restore":true}`; it means clean termination intent, not death.

### Display metadata and cost refresh

`title`, `project`, `branch`, and `cost` travel with an accepted inventory as
optional display metadata, not as semantic evidence. The publisher obtains the
current session set from `client.session.list()` and, for every inventoried
session, obtains the authoritative current display cost by extracting the pure
summation part of the existing `updateSessionCost` rule (not its legacy DB write)
and applying it to
`client.session.messages({ path: { id } })`: sum only assistant
`message.info.cost` values, treating missing values as zero. A failed message
lookup does not block semantic inventory publication, but marks that session's
cost absent; the actor preserves its prior display cost and retries on the next
inventory rather than claiming a stale value is current. “Authoritative current
cost” means a successfully API-derived value is the source for display refresh
only; it never affects liveness, effective state, priority, association, or
restoration.

For every accepted inventory the actor upserts its `title`, `project`, and
`branch`, and upserts a supplied finite non-negative `cost`, into `intent_session`
in the same transaction that replaces `semantic_item`; a replay is idempotent.
Legacy `title`/`project`/`branch`/`cost` seeds a useful historical display before
the first inventory, but the first inventory carrying each field supersedes that
seed. These fields are deliberately outside “durable intent”; durable intent
remains status, priority, profile, cwd, and restore preference.

Replies are one v1 NDJSON object:
`{"v":1,"kind":"reply","request_id":"UUID","ok":true,"data":{}}` or
`{"v":1,"kind":"reply","request_id":"UUID","ok":false,"error":{"code":"...","message":"..."}}`.
Publisher error codes are `UNSUPPORTED_VERSION`, `INVALID_MESSAGE`,
`MESSAGE_TOO_LARGE`, `QUEUE_FULL`, `PROCESS_INVALID`, `ASSOCIATION_REJECTED`,
`SOURCE_NOT_READY`, and `STALE_SOURCE`. `SOURCE_NOT_READY` is temporary: the
publisher retains the exact event envelope and retries it with bounded
backoff, without re-sending `hello`; later events remain behind it. A
`STALE_SOURCE` reply is permanent for that publisher generation: the
publisher stops and discards held events without retry or resurrection.
`ok` means accepted for reduction, not that a projection changed.
Timeout/disconnect/rejection is silently counted by the plugin and does not
alter OpenCode or the desktop.

## Association, Discovery, and Reconciliation

An association is keyed by the three identities:

```text
OpenCode = (boot_id, pid, /proc/<pid>/stat field 22 starttime_ticks)
Kitty    = (boot_id, kitty_pid, /proc/<pid>/stat field 22 starttime_ticks)
Session  = session_id
```

The state machine is `unassociated -> hello_validated -> active`, where active
has orthogonal `restore_eligible|restore_disabled`; terminal states are only
`superseded` and `dead`. It accepts `hello` only after
the OpenCode incarnation is present, has an `opencode` executable/argv identity,
and the Kitty incarnation is present with `comm == kitty`. It then requires
exactly one xdotool window for the Kitty PID that is present in the i3 tree. The
actor assigns `oc_<session_id>` to that X11 window and records its real
workspace and output/monitor. Missing, ambiguous, or absent windows leave the
publisher `unassociated`; `/proc` discovery may record it as
`unassociated_instance` but never guesses a session and never projects it.

The 1-second liveness collector enumerates matching OpenCode processes from
`/proc`, rereads boot ID/start time/identity, resolves Kitty PID to X11, and
looks up the i3 tree. A successful complete process-and-window report updates
the binding's actor-monotonic `last_liveness_ok`. A failed definitive process or
window check immediately makes the binding `dead`; otherwise it is removed
**mandatory at 30 seconds** after its last successful complete report. Failed
liveness rejects all later events/inventories for that binding.

On a validated Y for an active Kitty, OpenCode, or session already owned by X,
the reducer uses one `BEGIN IMMEDIATE` transaction: mark every conflicting X
`superseded`, disable X restore eligibility, revoke X publisher generation, then
insert Y active with restore eligibility enabled. Only after commit may Y enter the projection. Every later X
message, including a higher sequence/generation, `goodbye`, movement, or
inventory is `STALE_SOURCE` and changes neither semantics, current location,
nor restore preference. An active `goodbye` sets its binding/session restore
eligibility false but remains displayed while liveness succeeds; an unclean
loss retains its last durable restore eligibility.

Every successful collector report compares `(workspace, monitor)` to the
binding. A change atomically updates both the observed location and
`intent_session.preferred_restore_workspace` / `preferred_restore_monitor`.
Thus a verified move from workspace 3 to 13 restores at 13; Polybar still maps
the live location using `((workspace - 1) % 10) + 1`.

For each active binding, its owning publisher's newest accepted inventory is
confirmed for **5 seconds** measured from reducer receipt. An inventory is
accepted only if its sequence is newer than that source's accepted inventory;
older events cannot replace it. At 5s without a successful inventory, retain
the last confirmed color with `degraded: true`, or emit degraded `unknown` if
there was none. It remains visible until liveness fails/30s expires. Inventory
failure, conflicting parent graph, or unknown status is degraded/unknown, never
idle. Root traversal includes live descendants and has exact precedence
`permission or question > idle > busy > unknown`; a slot uses the same ranking
and has `degraded: true` if any contributing live binding is degraded.

`Instant` is intentionally process-local. On daemon restart no persisted
liveness or semantic timestamp is treated as fresh: the daemon creates a new
generation, immediately runs a full collector/inventory reconciliation, and
first publishes an empty or newly validated complete projection. After a
hibernation/resume, a tick later than 2 seconds triggers this same immediate
full reconciliation before normal projection; valid unchanged incarnations stay
valid. Wall-clock changes cannot age a binding.

## SQLite, Migration, and Snapshot Contracts

### Corrective schema-v4 parent repair

`intent_session.parent_session_id` is the durable historical listing edge. For
an existing v3 database with intent rows, startup first opens the persisted
OpenCode SQLite source read-only, validates its schema, and pages a complete
`(id,parent_id)` snapshot with WAL visibility and a bounded busy timeout. Only
after that snapshot succeeds does one destination `BEGIN IMMEDIATE` transaction
add the v4 index, stage the snapshot, update exact matching parent edges, write
the repair marker, and insert schema version 4. A source/read/conversion,
DDL/write, or marker failure leaves the destination at byte/schema/data/version
v3; actor restore and IPC readiness are not reached. A completed v4 database
does not reopen the source. Fresh empty databases create v4 directly, while
fresh/import backfill writes source parent metadata in its own authoritative
import transaction. It sets null parents explicitly, preserving legitimate
untitled roots while hiding titled, empty, orphaned, historical, and inactive
children. Existing intent/display/live fields are never rewritten.

All root-like SQL projections use `intent_session.parent_session_id IS NULL`,
not title/project heuristics or materialized-child joins. Event reduction keeps
updating this same durable edge for `session.created` and `session.updated`
without changing liveness, restore eligibility, or semantic freshness.

The actor enables `foreign_keys=ON`, WAL, and a 5s busy timeout. Versioned,
transactional migrations create these tables (timestamps ending `_unix_ms` are
diagnostic/listing wall time only):

| Table | Key/constraints and purpose |
|---|---|
| `schema_migration` | `version INTEGER PRIMARY KEY`, applied time. |
| `intent_session` | `session_id TEXT PRIMARY KEY`; `status CHECK(open,closed,reopen,stash)`, nonnegative `priority`, `profile`, `cwd`, optional display `title`, `project`, `branch`, and nonnegative `cost`, nullable preferred workspace/monitor, `restore_eligible INTEGER CHECK(0,1)`. Only status/priority/profile/cwd/restore preference are durable intent. |
| `opencode_incarnation`, `kitty_incarnation` | Composite primary keys `(boot_id,pid,starttime_ticks)`; expected identity and diagnostic metadata. |
| `publisher_source` | Composite primary key `(publisher_id,publisher_generation)` and greatest accepted sequence. |
| `binding` | Integer primary key; FKs to session, both incarnations, and publisher source; state check `active|superseded|dead`, `restore_eligible CHECK(0,1)`, server `association_generation`; unique partial indexes for active `session_id`, active OpenCode tuple, and active Kitty tuple. |
| `semantic_item` | Primary key `(publisher_id,publisher_generation,session_id)`; parent, status, permission/question flags, and inventory display metadata (`title`, `project`, `branch`, `cost`); replaced as one inventory. Index publisher/source and parent. |
| `binding` location fields | `x11_window`, i3 mark, workspace, and monitor; partial unique X11 index while active. |
| `projection_meta` | Singleton `id=1 CHECK(id=1)`, durable `revision`, canonical material hash. |
| `import_marker` | `name TEXT PRIMARY KEY`, source path/hash and completion wall time. |

Schema migration 1 is exactly the following logical DDL (all `*_unix_ms`
columns are `INTEGER NOT NULL`, generated by the daemon):

```sql
CREATE TABLE schema_migration(version INTEGER PRIMARY KEY, applied_unix_ms INTEGER NOT NULL);
CREATE TABLE intent_session(
  session_id TEXT PRIMARY KEY, status TEXT NOT NULL DEFAULT 'open'
    CHECK(status IN ('open','closed','reopen','stash')),
  priority INTEGER NOT NULL DEFAULT 0 CHECK(priority >= 0),
  profile TEXT NOT NULL DEFAULT 'personal', cwd TEXT, title TEXT NOT NULL DEFAULT '',
  project TEXT NOT NULL DEFAULT '', branch TEXT, cost REAL NOT NULL DEFAULT 0
    CHECK(cost >= 0), preferred_restore_workspace INTEGER,
  preferred_restore_monitor TEXT, restore_eligible INTEGER NOT NULL DEFAULT 0
    CHECK(restore_eligible IN (0,1)), created_unix_ms INTEGER NOT NULL,
  updated_unix_ms INTEGER NOT NULL
);
CREATE TABLE opencode_incarnation(
  boot_id TEXT NOT NULL, pid INTEGER NOT NULL CHECK(pid > 0),
  starttime_ticks INTEGER NOT NULL CHECK(starttime_ticks > 0), executable TEXT NOT NULL,
  PRIMARY KEY(boot_id,pid,starttime_ticks)
);
CREATE TABLE kitty_incarnation(
  boot_id TEXT NOT NULL, pid INTEGER NOT NULL CHECK(pid > 0),
  starttime_ticks INTEGER NOT NULL CHECK(starttime_ticks > 0), comm TEXT NOT NULL,
  PRIMARY KEY(boot_id,pid,starttime_ticks)
);
CREATE TABLE publisher_source(
  publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL,
  max_accepted_seq INTEGER NOT NULL DEFAULT 0 CHECK(max_accepted_seq >= 0),
  PRIMARY KEY(publisher_id,publisher_generation)
);
CREATE TABLE binding(
  binding_id INTEGER PRIMARY KEY, session_id TEXT NOT NULL REFERENCES intent_session(session_id),
  op_boot_id TEXT NOT NULL, op_pid INTEGER NOT NULL, op_starttime_ticks INTEGER NOT NULL,
  kitty_boot_id TEXT NOT NULL, kitty_pid INTEGER NOT NULL, kitty_starttime_ticks INTEGER NOT NULL,
  publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL,
  association_generation INTEGER NOT NULL CHECK(association_generation > 0),
  state TEXT NOT NULL CHECK(state IN ('active','superseded','dead')),
  restore_eligible INTEGER NOT NULL CHECK(restore_eligible IN (0,1)),
  inventory_seq INTEGER NOT NULL DEFAULT 0 CHECK(inventory_seq >= 0),
  x11_window INTEGER, i3_mark TEXT, workspace INTEGER, monitor TEXT,
  FOREIGN KEY(op_boot_id,op_pid,op_starttime_ticks)
    REFERENCES opencode_incarnation(boot_id,pid,starttime_ticks),
  FOREIGN KEY(kitty_boot_id,kitty_pid,kitty_starttime_ticks)
    REFERENCES kitty_incarnation(boot_id,pid,starttime_ticks),
  FOREIGN KEY(publisher_id,publisher_generation)
    REFERENCES publisher_source(publisher_id,publisher_generation)
);
CREATE TABLE semantic_item(
  publisher_id TEXT NOT NULL, publisher_generation TEXT NOT NULL, session_id TEXT NOT NULL,
  parent_session_id TEXT, status TEXT NOT NULL, pending_permission INTEGER NOT NULL CHECK(pending_permission IN (0,1)),
  pending_question INTEGER NOT NULL CHECK(pending_question IN (0,1)), title TEXT, project TEXT,
  branch TEXT, cost REAL CHECK(cost >= 0),
  inventory_seq INTEGER NOT NULL, PRIMARY KEY(publisher_id,publisher_generation,session_id),
  FOREIGN KEY(publisher_id,publisher_generation) REFERENCES publisher_source(publisher_id,publisher_generation)
);
CREATE TABLE projection_meta(
  id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL CHECK(revision >= 0), material_hash TEXT NOT NULL
);
CREATE TABLE import_marker(
  name TEXT PRIMARY KEY, source_path TEXT NOT NULL, source_sha256 TEXT, completed_unix_ms INTEGER NOT NULL
);
CREATE UNIQUE INDEX ux_active_session ON binding(session_id) WHERE state='active';
CREATE UNIQUE INDEX ux_active_opencode ON binding(op_boot_id,op_pid,op_starttime_ticks) WHERE state='active';
CREATE UNIQUE INDEX ux_active_kitty ON binding(kitty_boot_id,kitty_pid,kitty_starttime_ticks) WHERE state='active';
CREATE UNIQUE INDEX ux_active_x11 ON binding(x11_window) WHERE state='active' AND x11_window IS NOT NULL;
CREATE INDEX ix_intent_list ON intent_session(project,status,updated_unix_ms DESC);
CREATE INDEX ix_intent_priority ON intent_session(status,priority DESC);
CREATE INDEX ix_binding_state ON binding(state);
CREATE INDEX ix_binding_workspace ON binding(workspace) WHERE state='active';
CREATE INDEX ix_semantic_parent ON semantic_item(publisher_id,publisher_generation,parent_session_id);
```

Indexes also cover `intent_session(project,status,updated_unix_ms DESC)`,
`intent_session(status,priority DESC)`, `binding(state)`, and active binding
location workspace. There is no `session_state` view and no persistent event or
per-message debug log.

Migration v1 creates the schema. On the first successful v1 startup, the
daemon opens `~/.local/share/opencode/session-tracker.db` read-only, reads rows
into memory, then starts one new-DB `BEGIN IMMEDIATE` transaction. If
`import_marker('legacy-session-tracker-v1')` exists it does nothing. Otherwise,
for each absent session ID it inserts:

| Legacy column | New value |
|---|---|
| `priority` | `priority` |
| `status=closed` | `status=closed` (archive intent) |
| `status=stash` | `status=stash` |
| `status=reopen` | `status=reopen` |
| `status=open` | `status=open` |
| `profile` NULL | `personal`; otherwise exact profile |
| `cwd` | `cwd` |
| `workspace_i3` | `preferred_restore_workspace` |
| legacy monitor | never exists: `preferred_restore_monitor=NULL` |
| `title`, `project`, `branch`, `cost` | imported optional historical display metadata only; `cost` is coerced to finite non-negative number or `0` |

It sets new created/updated wall times to import time, leaves `restore_eligible`
false until a validated binding exists, and imports none of `terminal_open`,
legacy timestamps/facts, wait state, PID/window/mark, or semantic state.
`title`/`project`/`branch`/`cost` are explicitly optional display metadata, not
intent or live state. The marker is inserted last in that same transaction. Any
source read, row conversion, or write failure rolls back the new transaction,
leaves the old file untouched, emits one rate-limited error, and retries next
startup. A later accepted inventory may refresh those four display fields only;
none can prove liveness, semantics, or restore eligibility.

After each reducer projection, the daemon serializes this complete schema-v1
object at `$XDG_RUNTIME_DIR/opencode-session-reconciler/polybar-snapshot.json`,
with slot keys `"1"` through `"10"` only when projectable:

```json
{
  "schema_version": 1,
  "daemon_generation": "UUIDv4",
  "revision": 42,
  "generated_at_unix_ms": 1783852800000,
  "slots": {"3": {"color":"idle", "degraded":true}}
}
```

`revision` is a durable unsigned integer incremented only when canonical
`slots` materially changes; it does not change for a timestamp-only publication.
`daemon_generation` is a fresh UUID at each daemon start, so a reader replaces
all earlier state even if revision is unchanged. `generated_at_unix_ms` is the
daemon's UTC clock solely for reader freshness. The actor first commits durable
state/revision, then writes `<snapshot>.tmp.<pid>.<counter>` mode `0600` in the
same runtime directory, `write_all`, `sync_all`, `rename` to
`polybar-snapshot.json`, and `fsync`s the directory. A write failure leaves the
last complete file intact and retries next tick with the committed revision.

Polybar polls exactly once per second with its own wall clock. It renders empty
and retains no prior slots unless JSON is complete schema v1, every slot has a
valid color and boolean degradation flag, `generated_at_unix_ms <= now+1000`,
and `now-generated_at_unix_ms <= 3000`. A new `daemon_generation` replaces, not
merges with, old slots. It renders `unknown` neutrally and appends `•` for
`degraded`; it never queries SQLite, waits on an inotify trigger, or reconciles.

## RPC and CLI Compatibility

Request NDJSON uses the same path/framing but `kind:"request"` and a 2-second
connect/write/read deadline. `{v:1,kind:"request",request_id,op,args}` always
gets the reply envelope above. Operations are `list`, `match_prefix`,
`session_detail`, `set_status`, `list_priority`, `set_priority`, `swap_priority`,
`prepare_launch`, `continue_for_cwd`, `restore_candidates`, `jump_candidate`,
`active_kitty_targets`, and `status`. All mutations are reducer commands.
`prepare_launch`
atomically updates title/project/cwd metadata when applicable and returns
`session_id,cwd,profile`; `restore_candidates` returns only uncleanly-lost,
restore-eligible durable intents and preferred workspace/monitor; `jump_candidate`
returns a validated location/mark only. Errors are `NOT_FOUND`, `AMBIGUOUS`,
`INVALID_ARGUMENT`, `CONFLICT`, and `DAEMON_UNAVAILABLE`.

All list-like operations use this exact row DTO (nullable `workspace` and
`effective_state` mean no validated live binding):

```json
{"session_id":"ses_...","project":"/path","cwd":"/path","title":"...",
 "branch":"main","cost":1.23,"status":"open","priority":2,"profile":"personal",
 "created_at_unix_ms":0,"updated_at_unix_ms":0,
 "effective_state":"permission|question|idle|busy|unknown|null","workspace":3}
```

`cost` is always a finite non-negative number and remains display-only in every
DTO, including `session_detail`; the daemon never derives live meaning from it.

| RPC op | Exact `args` | `data` contract |
|---|---|---|
| `list` | `{project: string\|null}` | Root rows in the exact row DTO above; same current CLI sort. The `project` filter is the sole default/current/`--project` filter. |
| `match_prefix` | `{prefix: string}` | All matching root rows in the exact row DTO; client preserves zero/multiple diagnostics. |
| `session_detail` | `{session_id: string}` | One exact row DTO for detail/header rendering. Existing OpenCode message-detail adapter remains separately read-only; it receives this metadata from RPC, not either tracker DB. |
| `set_status` | `session_id`, `status` | Updated row; validates the four current status values. |
| `list_priority` | `{project: string\|null, cwd: string\|null}` | Live validated root rows ordered `priority DESC, session_id ASC`, using the exact row DTO. `null,null` means all projects/cwds; the priority manager uses this because its current UI has no cwd/project filter. Non-null fields are AND filters for future callers. |
| `set_priority` | `{session_id: string, priority: integer>=0}` | Updates one root intent and refreshes its time. |
| `swap_priority` | `{first:{session_id,expected_priority}, second:{session_id,expected_priority}}` | One reducer transaction checks both current priorities, swaps them, refreshes both times, or returns `CONFLICT`; replies with the two exact row DTOs. This preserves priority-manager’s current atomic move-up/down behavior. |
| `prepare_launch` | `session_id,cwd` | `session_id,cwd,profile`; atomically changes listing project/cwd and clears branch-equivalent metadata before `st` writes its existing launch file. |
| `continue_for_cwd` | `cwd` | Newest open/reopen session ID or `NOT_FOUND`. |
| `restore_candidates` | none | `session_id,cwd,profile,title,preferred_restore_workspace,preferred_restore_monitor` for uncleanly lost, restore-eligible open/reopen bindings only. |
| `jump_candidate` | `focused_mark:string|null` | Highest current candidate by permission then idle, priority descending, oldest confirmed idle; includes validated `workspace,monitor,x11_window,i3_mark`. |
| `active_kitty_targets` / `status` | none | Validated Kitty incarnations for graceful reset / health, generation, revision, and aggregate diagnostics counters. |

| Existing surface | Daemon mapping and preserved behavior |
|---|---|
| default, `-c/--current`, `-a/--all`, `-p/--project`, `-l/--list` | `list`; default/current filter is `cwd`, `--all` wins, root rows only, existing open/reopen → stash → closed grouping and `updated_at DESC` order, headers, ANSI rows, separators, empty text, and “Try --all” wording stay byte-compatible. The existing seven-column cost output is preserved: zero is seven blanks; nonzero is `$${cost.toFixed(2)}` right-aligned, cyan for active rows and dim otherwise. |
| `close|closed|open|reopen|stash <prefix>` | `match_prefix` then `set_status`; retain current invalid-status, no-match, multi-match, 16-character ID/title diagnostics, badge output, and exit 1/0 behavior. |
| interactive Tab, search, refresh, `p`, Alt-j/k, Enter/`o`, `e` | Existing pure UI/key behavior remains. Reload/list/priority calls use RPC and retain the cost field; status/priority writes use RPC. `session_detail` supplies the row/header (including cost); detail expansion remains the existing read-only OpenCode DB query. |
| launch and `--launch-file` | `prepare_launch` precedes unchanged tab-separated launch file. `st` keeps `/dev/tty`, OSC 7, launcher/profile selection, alternate-screen cleanup, child exit propagation, and releases stdin before child launch. |
| `-h/--help` | Printed before any RPC, exact current stdout text, exit 0 even during outage. |
| any data operation while unavailable | `sessions-track: reconciler daemon unavailable` on stderr, exit 1; `st` propagates it unchanged. No legacy/new DB or stale-state fallback. |

### Priority-manager cutover contract

`ai/opencode-personal/plugins/priority-manager.ts`, enabled by
`ai/opencode-personal/tui.json` `plugin[1]`, is an exhaustive consumer in this
cutover. It is adapted, not rewritten as a second state manager: extract an
injectable RPC client/formatter seam, replace `bun:sqlite`, `os`, and `path`
imports with short-lived daemon RPC calls, and retain its command title, dialog
labels, truncation, icons, ordering, and move-up/down flow. Its list call is
`list_priority {project:null,cwd:null}` and displays `title`, `branch`,
`priority`, `effective_state` (the existing idle/permission icon mapping), and
the binding's actual `workspace`; an unavailable daemon produces its existing
error toast. It must never open `session-tracker.db` or `session-reconciler.db`.

On a move it calls `swap_priority` with the two displayed IDs and expected
priorities, then refreshes via `list_priority`; it does not synthesize workspace
or state and does not rely on any cwd/project filtering today. Tests inject a
fake RPC transport for empty/error/list/swap/conflict paths and assert no
`Database` import or tracker-path access. Parent-repository tests also parse the
enabled `tui.json` path so the active configuration cannot silently retain the
legacy implementation.

## Service Lifecycle

The parent repository owns `system/session-reconciler/systemd/` and
`system/session-reconciler/scripts/install.sh`. The daemon unit is exactly:

```ini
[Unit]
Description=OpenCode session reconciler
After=graphical-session.target
PartOf=graphical-session.target

[Service]
Type=simple
ExecStart=%h/.local/bin/session-reconciler daemon
Restart=on-failure
RestartSec=2
RuntimeDirectory=opencode-session-reconciler
RuntimeDirectoryMode=0700
Environment=SESSION_RECONCILER_RUNTIME_DIR=%t/opencode-session-reconciler
Environment=SESSION_RECONCILER_DATA_PATH=%h/.local/share/opencode/session-reconciler.db
Environment=RUST_LOG=session_reconciler=info

[Install]
WantedBy=graphical-session.target
```

The program uses `$XDG_RUNTIME_DIR` (normally `%t`) and
`${XDG_DATA_HOME:-$HOME/.local/share}`; the unit does not self-daemonize or
write a PID file. `oc-restore.service` is a separate `Type=oneshot`,
`After=`/`Requires=session-reconciler.service`, `PartOf=` and
`WantedBy=graphical-session.target`, with `ExecStart=%h/.dotfiles/system/i3/oc-restore.sh`;
it has no restart policy to avoid duplicate launches. `install.sh` builds the
nested release binary, atomically installs it mode `0755` at `~/.local/bin`,
installs units mode `0644` under `~/.config/systemd/user`, runs
`systemctl --user daemon-reload`, then enables and starts both units. It is the
only install/update/enable/start owner.

On `EADDRINUSE`, startup probes v1 `status` for 200ms. A responding daemon is
left alone and startup exits nonzero; only a nonresponsive socket owned by the
current user is unlinked, then bind retries once. SIGTERM stops accepting,
finishes or rolls back the active transaction, writes the latest valid complete
projection if possible, removes the socket, and exits. Restart and resume always
run overdue full reconciliation before the next normal projection.

## Exhaustive Cross-Repository Cutover and Rollback

| Location | Replacement / test seam | Cutover and rollback |
|---|---|---|
| nested `plugin.ts` | bounded publisher only; Bun fake socket/clock tests | Stop/reload old plugin before enabling daemon; revert plugin/gitlink and restart legacy plugin to roll back. |
| nested `bin/{sessions-track,st}` and `bin/lib/{core,ui,types,details}` | RPC client plus existing pure UI/read-only detail adapter; CLI golden/fake-RPC tests | No DB fallback; revert nested commit restores current commands. |
| parent `ai/opencode-personal/plugins/priority-manager.ts` | Adapt to the thin `list_priority`/`swap_priority` RPC client; fake-RPC TUI tests cover rows, daemon error toast, atomic swap/conflict, and refresh | This enabled plugin is stopped with OpenCode before sole-owner declaration, updated in the coordinated parent-repository commit, and only reloaded after daemon health succeeds. Rollback stops OpenCode first, then restores this direct-legacy-DB version only after the daemon is stopped. |
| parent `ai/opencode-personal/tui.json` `plugin[1]` | Keep the same enabled `./plugins/priority-manager.ts` path, now resolving to the RPC-only implementation; configuration-path test | The active TUI configuration is deployed with the adapted plugin, never removed as a way to hide an unresolved legacy reader. Reverting it happens only in the rollback order above. |
| nested `bin/kill-opencode` | Retained as an independent process-kill utility; it never reads/writes tracker state | Shell mock test confirms no reconciler authority is introduced. |
| nested `bin/lib/{db,schema,writers,trigger}.ts` | Remove after RPC path is green, including tests/package manifest references | Deletion occurs only after daemon is authoritative; old DB remains untouched for rollback. |
| parent `system/i3/oc-env.sh`, `op.sh` | Runtime socket/RPC helper; `--continue` calls `continue_for_cwd`; launch does no SQLite/i3 state write | BATS fake RPC/i3 seam; old shell behavior returns only with full parent rollback. |
| parent `oc-restore.sh`, `oc-launch-trio.sh`, i3 `config` | `restore_candidates` plus preferred location; oneshot unit replaces `sleep 5 && oc-restore` autostart | Mock RPC/launcher tests; disable new units and restore old config/script commit to roll back. |
| parent `oc-jump-next.sh` and `$mod+p` binding | `jump_candidate` supplies validated target; script only focuses/syncs, never clears state | Fake RPC + mocked i3/xdotool BATS; revert script/binding. |
| parent `oc-reset.sh`, `oc-reset-logs.sh` and `~/.local/bin` symlinks | `active_kitty_targets` for graceful Ctrl-D; remove `_debug_log`, trigger, and `/tmp/session-diag.log` behavior | Mock RPC/kitty/launcher BATS; old reset scripts return only after service is stopped. |
| parent `system/polybar/polybar-session-states.sh`, `polybar-workspaces-designs.sh`, `config.ini` | strict snapshot parser and a 1s polling loop; remove DB query, trigger path, inotify watcher, and persistent `/tmp/polybar-ws-debug.log` | Fixture snapshots plus mocked i3 BATS; revert scripts/config to restore legacy reader. |
| parent `system/polybar/polybar-workspaces.sh` | Retained workspace-only renderer; no tracker read is added | Existing mocked-i3 test remains its seam. |
| parent `system/session-reconciler/{systemd,scripts}` | daemon/restore units and installer | Unit-file parser/install-mock tests; disable units, stop daemon, and restore parent commit. |
| parent `system/shell/bash_aliases` | `st` alias remains the nested `bin/st` entrypoint | Shell smoke test verifies invocation remains unchanged after the gitlink update. |

Coordinated local commits are: (1) Rust pure domain/store tests; (2) IPC,
collectors, snapshot, and disabled service; (3) publisher and daemon RPC CLI;
(4) **coordinated parent-repository commit** for snapshot/RPC consumers,
`priority-manager.ts`, its enabled `tui.json` path, and their tests; (5) parent
units/installer and the **gitlink update** to the nested commit; (6) deletion of
legacy ownership paths. Each is green and 150–250 changed lines where practical;
split before an 800-line review batch.

Runtime cutover is ordered and fail-closed: (1) stop/reload OpenCode, thereby
unloading the legacy priority manager and publisher; (2) stop legacy
Polybar/i3 writers and disable old autostart; (3) deploy the parent RPC-only
priority manager/config and nested artifacts, verify neither tracker DB is
opened by any remaining process; (4) install, import, and start the daemon; (5)
health-check `status`; (6) start new consumers and only then reload OpenCode.
Thus the priority manager cannot read or write the old DB while the daemon is
declared owner, nor can it fall back to the new DB. If any pre-health step fails,
OpenCode remains stopped and no sole-owner declaration is made. Rollback exactly
reverses that order: stop OpenCode first (unloading the RPC manager), stop new
consumers/daemon and disable units, restore the parent commit/config and nested
gitlink, then restart legacy consumers and OpenCode against the untouched old
DB. No process mixes the two ownership models.

## Verification and Observability

Strict RED-GREEN-REFACTOR precedes every behavior. Rust unit tests use fake
clock/reducer tables for dedupe, inventory precedence, 5s degradation, 30s
mandatory removal, restart/resume, root aggregation, and X→Y rejection. Temp
SQLite tests cover every migration/import mapping, constraints, rollback, and
revision, including legacy cost seeding, malformed cost coercion, and an accepted
inventory idempotently superseding imported display metadata. Unix-socket
integration tests cover framing, limits, deadlines, queueing, replies, stale
sockets, RPC outage, `session_detail`/`list` cost DTOs, and atomic
`swap_priority` conflict handling. `/proc`, xdotool, i3, and OpenCode inventory
traits have hermetic fakes. Bun publisher tests prove assistant-message cost
summation, non-assistant exclusion, message lookup failure preservation, and inventory
cost refresh without semantic side effects; CLI golden tests preserve zero/active/
inactive cost rendering in noninteractive and interactive lists. Parent TUI tests
inject the priority-manager RPC transport and assert its enabled config path,
workspace/state/title/branch display, no tracker SQLite import, swap refresh, and
daemon-error toast. BATS uses snapshot fixtures and mocked `i3-msg`, kitty, and
launchers. Never run i3, kitty, restore, workspace, or other graphical-session
scripts automatically; a live smoke test requires user approval after automated
suites pass.

Title-projection tests inject resolvers or use temporary OpenCode databases; they
cover one unique-ID batch, source authority and failure, and resolved paged
snapshots without opening an active OpenCode database.

Journald logs lifecycle, migration, socket recovery, and rate-limited error
classes only. It emits aggregate counters (accepted/dropped/rejected messages,
inventory failures, collector failures, snapshot failures) at most once per 60
seconds and exposes the same counters through `status`; it never persists or
logs every event, payload, session title, or `/tmp` debug stream. This removes
the prior persistent per-event debug logging failure mode.

## Previous Critical Findings Resolved

| Finding | Resolution in this design |
|---|---|
| Busy-before-idle contradicted the specification. | Root and slot ranking is explicitly `permission/question > idle > busy > unknown`. |
| Degraded sessions were hidden after 30s. | Only failed/30s-expired **liveness** removes; 5s semantic expiry retains degraded color/unknown. |
| Semantic cadence and mandatory liveness timing were undefined. | Inventory is exactly 2s, degradation exactly 5s, collector exactly 1s, removal mandatory at 30s. |
| A monotonic timestamp could not satisfy reader TTL/restart behavior. | Actor `Instant` controls validity; complete snapshots carry UTC `generated_at_unix_ms`, a new generation on restart, and strict 3s/+1s reader rules. |
| Legacy flags, title/project, cost, and CLI behavior were unresolved. | Transactional mapping/import table and complete RPC/CLI matrix define durable intent versus display metadata, OpenCode message-based cost refresh, output, exit, and outage behavior. |
| Snapshot/RPC, association, systemd, and parent cutover were incomplete. | Exact schemas, state machine, NDJSON/RPC, units, installer ownership, and per-file cross-repo replacement/rollback are specified. |
| Parent paths were outside the standalone repository boundary. | Every direct reader/writer/trigger and the parent gitlink/update order are enumerated. |
| Enabled priority manager remained a legacy SQLite authority. | The enabled plugin/config path, RPC DTOs, fake-RPC seam, coordinated parent commit, and stop-first cutover/rollback order now prevent old-DB access under daemon ownership. |

## Open Questions

None. The user authorized completion of these contracts.

---

## Post-Cutover Recovery and Paging v1 (Additive Amendment)

This amendment retains every sole-writer, schema, and legacy RPC contract above.
It fixes post-cutover availability without reintroducing a database fallback, and
adds `paging_v1` beside (not in place of) the existing collection RPCs.

### Plugin and service recovery

`plugin.ts` has exactly one export: the default V1 plugin module
`{ id: "session-tracker", server }`. `createSessionTrackerHooks` moves to
`publisher.ts` as the testable helper used by that entrypoint; no named helper,
plugin function, or test seam is exported from the plugin entry file. This avoids
OpenCode treating helper exports as plugins.

| Area | Choice | Rationale |
|---|---|---|
| Disconnected IPC client | A per-connection read/write `BrokenPipe`, reset, EOF, timeout, or aborted connection is counted, discarded, and the accept loop continues. Only listener/bridge failure is fatal. | A client that vanishes must not restart the daemon. |
| `ServiceError` | Use explicit fatal variants for startup/store, actor/projection-store, listener/bridge, signal, and joined-task failures; remove the generic `From<io::Error>` mapping that labels unrelated I/O as `Snapshot`. | Journald and restart policy must identify the failing subsystem. |
| Snapshot failure | Snapshot serialization/write/fsync errors increment `snapshot_failures`, retain the last complete file, and schedule retries at 1/2/5 seconds, then every 60 seconds until success. RPC and reduction continue. | A transient runtime-file failure cannot discard durable state or kill the service. |

Malformed but connected clients retain the existing protocol reply. A reply that
cannot be delivered is only a disconnected-client event. `status` exposes the
new counters/error class and this additive capability metadata:

```json
{
  "capabilities": {
    "paging_v1": {
      "operations": [
        "list_page",
        "match_prefix_page",
        "list_priority_page",
        "restore_candidates_page",
        "active_kitty_targets_page"
      ],
      "default_limit": 100,
      "max_limit": 250,
      "max_reply_bytes": 65536
    }
  }
}
```

Old clients ignore the unknown `capabilities` metadata. A paging-aware client
uses page operations only after verifying this exact `capabilities.paging_v1`
object, including operation order and every numeric value; absent, malformed, or
different metadata selects the legacy collection RPC fallback.

### Additive paged collections

New `list_page`, `match_prefix_page`, `list_priority_page`,
`restore_candidates_page`, and `active_kitty_targets_page` operations cover
every variable-size result. Existing operations and DTOs remain for old clients.
The first page materializes the correctly ordered, typed result inside the
actor into an immutable snapshot; later pages never re-query SQLite. Filters are
part of that snapshot: each cursor embeds the operation, snapshot UUID, and
offset, while the registry stores its canonical typed filter. A later request
whose operation or supplied filter differs is rejected as `invalid-cursor`.

```json
{"items":[/* existing row/candidate DTO */],"next_cursor":{"v":1,"op":"list","snapshot_id":"UUID","offset":50}}
```

`limit` defaults to 100 and is constrained to 1--250. Before writing a
reply, the daemon incrementally encodes the envelope and stops before the
65,536-byte NDJSON limit. A single DTO that cannot fit returns
`row-too-large`; a page envelope that cannot fit returns `response-too-large`.
Neither condition truncates data or creates a non-advancing cursor. A malformed
cursor, filter mismatch, or operation mismatch returns `invalid-cursor`.
Cursor expiry, eviction, an unknown snapshot, or daemon restart returns
`snapshot-expired`.

The actor-owned registry permits at most four snapshots, expires one after 60
seconds idle or five minutes absolute lifetime, and never refreshes the latter.
It admits at most 8 MiB per snapshot and 32 MiB total, measured from canonical
serialized DTOs; exhaustion returns `RESOURCE_EXHAUSTED` rather than evicting a
live cursor. The regular service tick purges expired entries. This bounds memory,
file descriptors (none are retained), and request work while preserving a stable
multi-page view during concurrent mutations.

### Consumers, rollout, and verification

`bin/lib/rpc.ts` gains typed page/cursor DTOs and a page-loop helper. The CLI
and `ai/opencode-personal/plugins/priority-manager.ts` consume all pages before
their existing sort/render/dialog flow. They use legacy collection RPC unless
`status.capabilities.paging_v1` exactly matches the advertised schema above;
once verified, only `snapshot-expired` restarts the whole traversal once and
never falls back to an oversized legacy reply. `invalid-cursor` is surfaced
immediately as an actionable failure and never restarts the traversal. Priority
moves still use the existing atomic `swap_priority`.

Rust tests cover sole plugin export, client disconnects during read/reply,
fatal-error classification, snapshot backoff/recovery, immutable ordering,
cursor/filter validation, byte boundaries, single-item overflow, registry limits
and expiry. Bun/parent tests cover typed page loops, old-daemon fallback, one
`snapshot-expired` restart, actionable `invalid-cursor` failure, and
priority-manager paging; all use fakes or temporary sockets/databases.

Live remediation is daemon-first: build/test and stage artifacts; verify the
committed import marker; atomically install the binary/units; daemon-reload and
restart **only** `session-reconciler`; then health-check recovery, snapshot, and
`paging_v1`. A completed import is a no-op and does not require stopping
OpenCode; an absent marker fails closed and requires a separately approved
quiescent import. Stage the plugin and priority-manager changes but do not stop,
reload, or restart OpenCode. Warn the user and wait for explicit approval before
the final OpenCode restart that loads them; only then verify publisher recovery
and the parent UI. No automatic live graphical or OpenCode action is permitted.

---

## Historical OpenCode Backfill Design (Additive Amendment)

This section extends the original one-time legacy import; every binding,
liveness, snapshot, RPC, CLI, systemd, and cross-repository cutover/rollback
contract above remains unchanged. It is historical metadata import only, not a
second authority or an alternative live-state path.

### Persisted-source adapter and deterministic merge

`import` gains a read-only OpenCode SQLite source adapter for
`${XDG_DATA_HOME:-$HOME/.local/share}/opencode/opencode.db`, specifically its
persisted `session` table (`id`, `parent_id`, `directory`, `title`, `cost`,
`time_created`, `time_updated`). It opens with SQLite read-only flags, never
`immutable` (so WAL contents are visible), holds a read transaction, validates
the expected schema, and keyset-pages `(time_created, id)` in batches of 500.
`client.session.list()` remains publisher inventory only and is never used as a
cutover source.

The importer first reads the legacy source. If it contains rows, its inclusive
cutoff is `MIN(session_status.created_at)` normalized to UTC milliseconds. It
then reads persisted OpenCode rows whose `time_created >= cutoff`, orders them
by `(time_created, id)`, and deduplicates by session ID with the legacy row
winning. An empty legacy source has no cutoff: the adapter does not scan
OpenCode history, creates no historical rows, and later accepted inventories
remain free to create normal live sessions.

| OpenCode field | Historical destination / rule |
|---|---|
| `id` | `intent_session.session_id`; empty IDs fail the import. |
| `title` | Display `title`, default `""`. |
| `directory` | Display `project` and durable `cwd`, default `""` / `NULL`. |
| `parent_id` | Nullable raw `parent_session_id`, with no FK so an excluded older parent is representable. |
| `time_created`, `time_updated` | Nullable `source_created_unix_ms` / `source_updated_unix_ms`; initialize local listing timestamps from valid normalized values. |
| `cost` | Finite non-negative display `cost`, otherwise `0`; never semantic evidence. |

Migration v2 adds the nullable parent/source-time columns and an
`import_source(marker_name, role, path, fingerprint)` record so a marker can
identify both legacy and OpenCode inputs. Backfilled-only rows receive only safe
defaults: `open`, priority `0`, profile `personal`, no preferred location, and
`restore_eligible=0`. Legacy duplicates retain all original legacy intent,
metadata, and restore preference. A later accepted inventory may refresh display
metadata only, under the original validated-inventory rules.

### Atomicity, marker, and failure handling

The original legacy mapping and this historical merge run as one cutover
transaction. After both read-only scans succeed, the sole reducer starts one
new-DB `BEGIN IMMEDIATE`, applies the legacy rows and absent backfill rows with
`ON CONFLICT(session_id) DO NOTHING`, records input fingerprints in
`import_source`, then inserts `import_marker('cutover-backfill-v2')` last. The
existing `legacy-session-tracker-v1` marker remains compatible evidence of the
old import but never suppresses this v2 combined operation.

Any source open/read/schema/conversion failure or new-DB write failure rolls
back the complete transaction, leaves both source databases byte-for-byte
untouched, creates neither v2 marker nor source records, and emits only the
existing rate-limited error class. With a non-empty legacy source, a missing,
unreadable, locked beyond retry, or incompatible OpenCode database is
fail-closed: the daemon is not ready, exits nonzero for systemd retry, and does
not complete a legacy-only import. Transient source-open/lock errors retry the
whole operation three times at 100/250/500 ms. Once the v2 marker commits, a
later startup is a no-op. The empty-legacy path is the deliberate exception: no
historical cutoff exists, so it does not require opening the OpenCode source.

### Historical-only safety and test seams

The adapter returns immutable pages through a fakeable trait; it has no reducer,
IPC, collector, or snapshot capability. A backfilled row creates no `binding`,
`semantic_item`, publisher source, incarnation, liveness timestamp, restore
candidate, X11 mark, or Polybar slot. Only the original validated association,
collector, and accepted-inventory flow can create those projections.

RED/GREEN tests use fake page readers plus temporary legacy/OpenCode/new SQLite
databases to cover WAL-visible reads, paging, inclusive cutoff, ordering,
legacy-wins dedupe, field defaults/coercion, excluded-parent representation,
empty legacy, marker replay, full rollback, retries, unavailable/incompatible
source fail-closed behavior, and unchanged source bytes. Actor/projection fakes
prove a backfilled row remains non-live until independent validation. These are
hermetic tests; they never start OpenCode, systemd, i3, Kitty, restore, or
workspace scripts.

### Required work-unit order

Before the existing P5 gitlink/cutover unit, complete the assigned nested work
in this order: **N8a** persisted source adapter and page-reader fakes; **N8b**
cutoff/merge, schema, mapping, and atomic import; **N8c** marker, rollback,
retry, and unavailable-source fail-closed behavior; **N8d** historical-only
actor/projection safety; and **N8e** removal of remaining legacy writer paths
and package/documentation references. P5 remains blocked until N8a–N8e are
green. The original stop-first cutover and reverse-order rollback matrix then
applies unchanged.
