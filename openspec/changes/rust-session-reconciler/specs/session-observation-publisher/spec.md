# Session Observation Publisher Specification

## Purpose

Define best-effort, incarnation-safe OpenCode observations without publisher state ownership.

## Requirements

### Requirement: Versioned Publisher Identity and Association

Each publisher MUST send schema version, random publisher-process ID, monotonically increasing arrival sequence, and OpenCode and available Kitty `(boot_id, pid, proc_starttime)` identities. The protocol supports raw event envelopes and `goodbye`; a restart uses a new publisher ID. The first relevant event containing a session ID establishes the source/binding and is forwarded. Without such an event, the plugin MUST create no newly live semantic state. `/proc` discovery alone MUST NOT guess a session.

#### Scenario: Bind an identified publisher
- GIVEN the first relevant raw event names valid OpenCode and Kitty incarnations and a session ID
- WHEN the reconciler accepts that event and validates liveness
- THEN it may create the binding and accept that publisher's observations

#### Scenario: Discover an unbound process
- GIVEN `/proc` finds an OpenCode process without an accepted association
- WHEN reconciliation runs
- THEN the process remains hidden and is not assigned a guessed session

### Requirement: Bounded Raw-Event Publication

The publisher MUST use a bounded best-effort channel and MUST NOT block OpenCode on connection, timeout, rejection, or daemon absence. It MAY retain only transport identity, process/Kitty/profile/cwd identity, a local sequence, bounded retry/queue, and clean dispose/goodbye. It MUST forward relevant original payloads unchanged where possible and MUST NOT derive state, write storage, perform desktop actions, periodically inventory, call `session.list/status/get/messages`, query permission/question APIs, refresh cost, run a timeout/reconfirmation protocol, or honor daemon-requested semantic resync.

#### Scenario: Daemon is unavailable
- GIVEN the reconciler socket cannot be reached
- WHEN an OpenCode event occurs
- THEN handling completes without waiting or making a durable or desktop-side change

#### Scenario: Stale transport delivery
- GIVEN the daemon accepted publisher sequence N
- WHEN the publisher later delivers sequence N or less
- THEN the daemon rejects it without changing materialized facts

### Requirement: Required Raw Events and Goodbye

The publisher MUST forward `session.created`, `session.updated`, `session.deleted`, `session.status`, deprecated `session.idle`, legacy/v2 permission asked/replied, and legacy/v2 question asked/replied/rejected events. `message.updated` is not required for semantic status. Metadata/cost MAY travel only in an already-forwarded session/message event and MUST NOT trigger a fetch or block status. `goodbye` deactivates its source cleanly; a delayed superseded goodbye MUST NOT affect its replacement.

#### Scenario: Reconnect without semantic resync
- GIVEN a live publisher reconnects after transport failure
- WHEN no new relevant event occurs
- THEN it does not query OpenCode or manufacture semantic state

#### Scenario: Clean termination deactivates
- GIVEN a bound publisher sends `goodbye`
- WHEN the reconciler accepts it
- THEN it immediately deactivates that source and does not retain newly live semantics

### Requirement: Auto-Discovered Plugin Entrypoint

The auto-discovered OpenCode plugin entry module MUST expose exactly one plugin factory and MUST NOT export test helpers. A load failure of that entry module MUST be observable and MUST have automated coverage.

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
