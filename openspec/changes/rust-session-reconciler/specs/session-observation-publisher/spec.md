# Session Observation Publisher Specification

## Purpose

Define best-effort, incarnation-safe OpenCode observations without publisher state ownership.

## Requirements

### Requirement: Versioned Publisher Identity and Association

Each publisher MUST send schema version, random publisher-process ID, monotonically increasing sequence, and OpenCode and available Kitty `(boot_id, pid, proc_starttime)` incarnations. The protocol MUST support `hello`, event, complete semantic inventory, and `goodbye`; a restart MUST use a new publisher ID. The reconciler MUST accept an association only after `hello`, a validated OpenCode incarnation, session ID, and validated Kitty incarnation. `/proc` discovery alone MUST NOT guess a session; unknown or discovered processes MUST remain hidden until this binding exists.

#### Scenario: Bind an identified publisher
- GIVEN `hello` names valid OpenCode and Kitty incarnations and a session ID
- WHEN the reconciler validates both incarnations
- THEN it may create the binding and accept that publisher's observations

#### Scenario: Discover an unbound process
- GIVEN `/proc` finds an OpenCode process without an accepted association
- WHEN reconciliation runs
- THEN the process remains hidden and is not assigned a guessed session

### Requirement: Bounded, Idempotent Publication

The publisher MUST use a bounded best-effort channel and MUST NOT block OpenCode on connection, timeout, rejection, or daemon absence. It MUST bound message size and MAY discard queued work. Publishers MUST NOT write reconciler storage, derive state, or perform i3, Kitty, restore, or Polybar actions. A complete inventory MUST be idempotent and supersede older observations from its publisher.

#### Scenario: Daemon is unavailable
- GIVEN the reconciler socket cannot be reached
- WHEN an OpenCode event occurs
- THEN handling completes without waiting or making a durable or desktop-side change

#### Scenario: Inventory follows an old event
- GIVEN an inventory was accepted for a publisher sequence
- WHEN an older event arrives afterward
- THEN the event MUST NOT replace the inventory-confirmed semantics

### Requirement: Semantic Inventory Cadence and Goodbye

Each live publisher MUST send a complete semantic inventory at startup, on reconnect, and every 2 seconds while alive. The inventory MUST include session metadata, parent relationships, status, pending permissions, and pending questions; it MAY refresh non-semantic `title` and `project`. `goodbye` MUST identify its publisher incarnation and request disabled restore eligibility, but MUST NOT claim death or remove a liveness-valid binding. A delayed `goodbye` from a superseded publisher MUST NOT affect its replacement.

#### Scenario: Reconnect inventory
- GIVEN a live publisher reconnects after transport failure
- WHEN the connection is restored
- THEN it sends a complete inventory before relying on later events

#### Scenario: Clean termination remains live
- GIVEN a bound publisher sends `goodbye` and its process/window still validate
- WHEN the reconciler projects the binding
- THEN it remains displayed while becoming ineligible for automatic restore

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
