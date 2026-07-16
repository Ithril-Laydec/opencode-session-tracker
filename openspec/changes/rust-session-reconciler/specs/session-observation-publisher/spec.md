# Session Observation Publisher Specification

## Purpose

Define the lossy, source-backed OpenCode event publisher. The publisher owns no
semantic state, durable state, liveness decision, or desktop action.

## Requirements

### Requirement: Exact Source-Backed Event Matrix

The publisher MUST forward exactly these ten EventV2 event names, preserving the
original event name and raw `properties` payload:

- `session.created`
- `session.updated`
- `session.deleted`
- `session.status`
- `session.idle`
- `permission.asked`
- `permission.replied`
- `question.asked`
- `question.replied`
- `question.rejected`

`message.updated`, permission/question v2 aliases, inventories, semantic
snapshots, and SDK-derived observations are not publisher events in this
contract. The publisher MUST NOT perform SDK semantic reads, including session,
message, permission, or question queries, cost refreshes, or reconciliation.

#### Scenario: Preserve a supported raw event

- GIVEN OpenCode emits one of the ten supported EventV2 names
- WHEN the hook accepts it
- THEN it forwards the original name, raw `properties`, session identity, and
  publisher identity without semantic rewriting or an SDK read

#### Scenario: Drop an unsupported event

- GIVEN OpenCode emits an unsupported event name or malformed event shape
- WHEN the hook receives it
- THEN it drops the event without enqueueing, transport, reply, or semantic
  side effect

### Requirement: Self-Contained First Event

The first event MUST be a self-contained `event` message with schema version,
publisher ID and generation, sequence `1`, complete OpenCode and Kitty
incarnation identities, session identity, profile, cwd, raw event name, and raw
properties. The Kitty identity is part of event self-sufficiency: `kitty:null`,
missing Kitty fields, invalid boot ID, non-positive PID, or non-positive process
start ticks makes the external event invalid. If a complete Kitty identity is
unavailable, the event is a lossy drop; it is not retried or replaced by a
discovery/hello step. No `hello` or other prerequisite message exists. A
publisher restart uses a new publisher ID and generation. `/proc` discovery
alone MUST NOT guess a session or create semantic state.

#### Scenario: Start with the first event

- GIVEN the publisher has just started and receives a valid supported event
- WHEN it sends that event
- THEN the event is self-contained with complete OpenCode and Kitty identities
  and sequence `1`; the daemon may materialize it before liveness validation,
  but it does not project it as live yet

#### Scenario: Drop an event without a complete Kitty identity

- GIVEN a supported event has a missing or malformed Kitty incarnation
- WHEN the publisher attempts its one bounded send
- THEN the event is dropped as external-invalid without a reply, retry,
  reservation, actor handoff, or semantic/state side effect

#### Scenario: No hello prerequisite

- GIVEN no hello message has been sent
- WHEN the first valid event arrives
- THEN the daemon can accept and materialize that event without waiting for a
  hello or inventory

### Requirement: True Fire-and-Forget Transport

The hook MUST enqueue through a bounded non-blocking queue and return without
waiting for transport, daemon processing, or a publisher response. For each
queued event, the background sender MAY make at most one bounded connect/write
attempt. It MUST NOT read publisher replies and MUST NOT implement
acknowledgements, retries, backoff, rehello, held events, reservations, or
publisher-side recovery. A failed event MUST NOT prevent later events from
being attempted with their already-assigned sequences.

Loss is an accepted contract at queue full, connect failure, write failure,
daemon outage, arrival reorder, and publisher process shutdown. Sequence gaps
are valid. The queue MUST remain bounded and MUST NOT block the OpenCode hook.

#### Scenario: Continue after a failed event

- GIVEN event N's one connect/write attempt fails
- WHEN event N+1 is received
- THEN the hook returns promptly and event N+1 may receive its own one attempt;
  event N is not held, retried, or allowed to block it

#### Scenario: Daemon outage and queue pressure

- GIVEN the daemon is unavailable or the bounded queue is full
- WHEN one or more valid events arrive
- THEN the hook returns without waiting, drops only the events that cannot be
  queued or sent, and continues accepting later hook calls

#### Scenario: Reordered delivery

- GIVEN valid events are delivered to the daemon out of order
- WHEN the daemon receives them
- THEN it applies its arrival/high-water rules; the publisher does not retry,
  reorder, or repair the sequence

### Requirement: No Publisher Reply Contract

Publisher sockets are one-way. The daemon MUST NOT send publisher
acknowledgements, success replies, error replies, or retry instructions, and
the publisher MUST NOT read for them. RPC request/reply traffic remains a
separate daemon interface and is unchanged by this requirement.

#### Scenario: One-way publisher socket

- GIVEN a valid, malformed, oversized, or unsupported publisher message
- WHEN the daemon handles the publisher connection
- THEN it performs no publisher reply/read protocol and closes or drops the
  connection after the bounded handoff

### Requirement: Explicit Lossy Shutdown

On shutdown, the publisher MUST reject new events, drop queued events without
draining, and allow only a naturally in-flight write to finish. It MAY make at
most one best-effort `goodbye` attempt without waiting for it. Shutdown loss is
accepted and MUST NOT block process exit.

#### Scenario: Stop with queued events

- GIVEN events remain queued when shutdown begins
- WHEN the publisher stops
- THEN queued events may be lost, no later event is accepted, and process
  shutdown does not wait for queue drain

#### Scenario: Best-effort goodbye

- GIVEN the publisher is stopping
- WHEN shutdown cleanup runs
- THEN it makes zero or one bounded goodbye attempt and never waits for a
  goodbye reply or retry

### Requirement: Legacy Hello Is Inert

If a legacy `hello` message remains parseable for compatibility, it MUST be
inert. It MUST NOT create a pending binding, event source, liveness authority,
restore authority, projection, or semantic state. New publishers MUST never emit
it.

#### Scenario: Ignore legacy hello

- GIVEN an obsolete legacy `hello` message
- WHEN the daemon parses it
- THEN it drops the message without creating any authority or state

### Requirement: Liveness Is Separate from Materialization

The daemon MUST validate the same supported event shape before actor/store
mutation, materialize accepted event semantics and source high-water before
physical liveness, and retain those facts in a non-projectable pending source.
Only a separately validated-live OpenCode/Kitty binding may project the
materialized facts. This publisher specification does not redefine association,
liveness, replacement, or snapshot rules; those are defined by the active
`session-reconciler` specification.

#### Scenario: Materialize before liveness

- GIVEN a valid first event arrives before collector validation
- WHEN the daemon reduces it
- THEN metadata, semantic facts, and source high-water may be durable, but no
  Polybar slot or live semantic state is projected until the binding validates

#### Scenario: Loss does not create false state

- GIVEN an event is lost or arrives after a liveness failure
- WHEN the daemon evaluates the source
- THEN it does not infer a replacement event, semantic inventory, or live
  binding from process discovery alone

### Requirement: Auto-Discovered Plugin Entrypoint

The auto-discovered OpenCode plugin entry module MUST expose exactly one plugin
factory and MUST NOT export test helpers. A load failure of that entry module
MUST be observable and MUST have automated coverage.

#### Scenario: Discover the production factory

- GIVEN OpenCode auto-discovers the configured plugin entry module
- WHEN it loads the module
- THEN the module exposes exactly one plugin factory

#### Scenario: Keep helpers out of the entry module

- GIVEN publisher test helpers exist
- WHEN the production entry module is inspected
- THEN no test helper is exported from that module

#### Scenario: Observe a failed load

- GIVEN the auto-discovered entry module cannot load
- WHEN OpenCode attempts plugin discovery
- THEN the load failure is observable and an automated test verifies that outcome
