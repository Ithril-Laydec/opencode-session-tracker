# Session Tracker Consumers Specification

## Purpose

Define daemon-backed commands, restoration, and Polybar integration across the nested repository and parent dotfiles.

## Requirements

### Requirement: Root-Only Session Collections

The `list`, paged `list`, `list_priority`, `restore_candidates`, and other
list-like root surfaces MUST return only rows whose durable
`parent_session_id IS NULL`. This classification MUST NOT depend on title,
project, activity, status, parent existence, or materialization. Explicit
session detail may still address a child when supported. The existing `(untitled)`
fallback remains valid only for a returned root with an empty title.

#### Scenario: `st -a` hides migrated child rows
- GIVEN a migrated child with an empty title and a legitimate untitled root
- WHEN the interactive `a` toggle requests all sessions
- THEN the child is absent, the root remains visible, and counts/cursors cover
  only roots

### Requirement: Complete Command Compatibility

`st` and `sessions-track` MUST preserve every current command, option, output, diagnostic, interaction, and exit behavior while obtaining data only through reconciler interfaces. This includes default, `--current/-c`, `--all/-a`, `--project/-p`, `--list/-l`, `--launch-file`, `--help/-h`; `close|closed|open|reopen|stash <prefix>`; Tab; priority Alt-j/k; Enter/`o`; search, refresh, ANSI/TTY/OSC behavior, launcher/profile behavior, and child exit propagation. `--all` MUST win; existing ordering, headers, rows, separators, empty/“Try --all” messages, prefix diagnostics, help, invalid-command/status diagnostics, and exits MUST remain exact. Help MUST succeed when the daemon is unavailable. A data operation during outage MUST emit `sessions-track: reconciler daemon unavailable` on stderr and exit 1, with `st` propagating it unchanged; it MUST NOT fall back to either SQLite database or stale live state.

When a title-bearing RPC operation fails with `TITLE_SOURCE_UNAVAILABLE`, both
CLIs MUST emit exactly `OpenCode title source is unavailable` on stderr and exit
1. They MUST NOT replace it with an outage diagnostic, use a local-title
fallback, or return partial rows. A cursor continuation consumes its already
resolved snapshot and therefore remains valid if the title source becomes
unavailable after its initial page.

#### Scenario: List with a filter
- GIVEN the reconciler is available
- WHEN a user runs `sessions-track --list --project X`
- THEN it emits the current compatible filtered listing without direct SQLite access

#### Scenario: Request help during outage
- GIVEN the daemon is unavailable
- WHEN a user runs `st --help`
- THEN it writes the exact current help to stdout and exits 0

#### Scenario: Query during outage
- GIVEN the daemon is unavailable
- WHEN a user runs a data command
- THEN it writes the specified diagnostic to stderr and exits 1 without fallback

### Requirement: Restore and Sole Consumer Cutover

Restore consumers MUST use reconciler intent and the latest validated restore workspace/monitor preference. A clean-goodbye binding MUST NOT restore; an uncleanly lost session MAY restore when durable intent permits it. Before declaring sole ownership, integration across this nested repository and parent dotfiles MUST cut over or disable every legacy direct reader, writer, and trigger; no consumer MAY directly access either database.

#### Scenario: Restore after movement and crash
- GIVEN a session moved from workspace 3 to 13 and then was uncleanly lost
- WHEN restoration is requested
- THEN its plan prefers workspace 13 and the latest validated monitor

#### Scenario: Complete cutover
- GIVEN a legacy Polybar, i3, plugin, or CLI direct database path remains enabled
- WHEN sole ownership is assessed
- THEN the cutover is incomplete and sole ownership MUST NOT be declared

### Requirement: Strict Snapshot Reader Contract

Polybar MUST poll `$XDG_RUNTIME_DIR/opencode-session-reconciler/polybar-snapshot.json` every second, using its local wall clock. It MUST accept only a complete, parseable schema-v1 snapshot whose `generated_at_unix_ms` is no more than 3 seconds old and no more than 1 second in the future. Missing, unreadable, invalid, stale, or future-dated snapshots MUST be rendered empty. A changed `daemon_generation` MUST replace all previously rendered state. Polybar MUST render only materialized snapshot slots, render `unknown` neutrally, add `•` when `degraded` is true, and MUST NOT query SQLite, wait for triggers, request reconciliation, fold events, or mutate state. Reduction occurs only at daemon event arrival, never during polling.

#### Scenario: Render a degraded live slot
- GIVEN a fresh complete snapshot has an idle slot with `degraded: true`
- WHEN Polybar polls it
- THEN it renders the idle color with `•` and no historical slot state

#### Scenario: Reject unsafe snapshot input
- GIVEN the snapshot is missing, unreadable, invalid, over 3 seconds old, or over 1 second future-dated
- WHEN Polybar polls it
- THEN it renders empty and retains no prior display

#### Scenario: Replace a generation
- GIVEN Polybar rendered generation A
- WHEN it reads a valid snapshot from generation B
- THEN it discards all generation-A slots before rendering generation B

### Requirement: Hermetic Consumer Verification

Consumer tests MUST use snapshot fixtures and mocked desktop interfaces. Tests MUST NOT execute i3, Kitty, restore, workspace, or other live graphical-session scripts.

#### Scenario: Test snapshot rendering
- GIVEN a fixture snapshot and mocked `i3-msg` response
- WHEN the consumer test runs
- THEN it verifies parsing and rendering deterministically without sending a live desktop command

### Requirement: Paginated RPC Client Compatibility

Consumers MUST read reconciler capability metadata and use v1 page operations for `list`, `list_priority`, `match_prefix`, `restore_candidates`, and `active_kitty_targets` when advertised. They MUST aggregate cursor pages in order, handle `snapshot-expired` by restarting the operation, and surface `row-too-large` or `response-too-large` without silently truncating data. For result sets that fit the reply limit, legacy calls and paginated aggregation MUST preserve existing command behavior.

#### Scenario: Aggregate a multi-page listing
- GIVEN the reconciler advertises v1 pagination and a listing spans multiple pages
- WHEN a consumer performs the listing operation
- THEN it aggregates every page in order and preserves the compatible output

#### Scenario: Restart an expired pagination snapshot
- GIVEN a consumer receives `snapshot-expired` while aggregating pages
- WHEN it retries the operation
- THEN it starts a new paginated operation rather than combining snapshots

#### Scenario: Preserve fitting legacy behavior
- GIVEN a legacy RPC result fits within the encoded-reply limit
- WHEN a compatible command requests that result
- THEN its output, diagnostics, and exit behavior remain unchanged
