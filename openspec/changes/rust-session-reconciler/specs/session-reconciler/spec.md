# Session Reconciler Specification

## Purpose

Define sole ownership of durable intent, validated bindings, reconciliation, and projection.

## Requirements

### Requirement: Durable Intent and Historical Metadata

The reconciler MUST solely write its database and projection, separate durable intent from observations, and retain intent after liveness loss. Import MUST preserve exact durable fields: priority, archive/stash/reopen state, profile, cwd, and restore workspace/monitor preferences. It MAY also import historical `title` and `project` solely for CLI listing/filtering; inventories MAY refresh them. `title` and `project` MUST NOT establish liveness, semantics, or restore eligibility. It MUST NOT import `terminal_open`, timestamps, semantic state, live state, or window/PID data.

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
