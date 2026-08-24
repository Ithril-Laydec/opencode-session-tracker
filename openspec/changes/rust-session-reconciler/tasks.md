# Tasks: Rust Session Reconciler

## #7959 Daemon-Only Deployment

- [x] Prepare and verify the reviewed `11e1de1` artifact without starting
  restore or touching OpenCode instances.
- [x] Create and prove a SQLite-backup-API schema-v3 rollback package before
  migration.
- [x] Restart only the daemon; migrate the active WAL-visible source atomically
  to v4 and validate hashes, service stability, root deltas, RPC/paging, CLI,
  snapshot, and Untitled classification.
- [ ] Manual Cutover and Rollback remain unchecked; no OpenCode/desktop/restore
  consumer action is authorized by this deployment.

## Corrective Unit: `st -a` Migrated Child Root Leakage

- [x] Diagnose daemon/RPC root leakage with aggregate-only checks and compare
  reconciler parent metadata against persisted OpenCode parent edges.
- [x] Add RED/GREEN coverage for legitimate untitled roots, empty and titled
  children, orphaned-parent children, and exact root-list classification.
- [x] Add schema-v4 parent-edge index and transactional, idempotent source repair
  without changing existing intent or live authority.
- [x] Read and validate the authoritative source before v3→v4 DDL, then commit
  DDL, exact parent updates, marker, and version 4 in one transaction.
- [x] Block actor restore/readiness for unprepared v3 databases when source is
  missing, unreadable, locked, incompatible, or conversion-failing; make v4
  startup source-independent.
- [x] Use the durable parent predicate across list, page, priority, continue,
  restore, and jump root surfaces.
- [x] Run realistic v3-file/WAL-source, rollback, retry, and root-predicate
  regressions; keep explicit import fail-closed on source failure.
- [x] Implement the explicitly authorized #7815 final coverage/provenance
  correction for verify-report #7809; Manual Cutover and Rollback remain
  unchecked.
- [ ] Independent final gate for verify-report #7809; Manual Cutover and
  Rollback remain unchecked.

### Corrective diagnosis

Read-only aggregate diagnosis found schema-v3 reconciler state with 8,632 intent
rows: 3,498 null-parent rows and 5,134 durable non-null parent rows. The
persisted OpenCode source contained 9,214 sessions, including 7,387 children;
5,134 matched exact durable edges and 2,253 matched children had a missing
durable parent edge. The daemon paged root surface returned 3,499 rows, 2,263
with empty titles, and no parent field in the DTO. The source/intent comparison
proves a mixed population: legitimate roots plus migrated children whose v3
parent metadata was never repaired. No titles, paths, IDs, prompts, or session
content were emitted.

Verification report #7069's later redacted rerun independently observed the same
failure class (2,253 source-confirmed durable-null children) and identified the
three blockers corrected by this unit: premature v4 commit, materialized-only
root predicates, and missing realistic v3/WAL/startup coverage.

### Corrective TDD evidence

| Behavior | RED | GREEN | Refactor |
|---|---|---|---|
| Exact source parent repair preserves intent | ✅ Added failing migration/import test first | ✅ Source edges repair atomically and marker is written only on success | ✅ Temporary source table keeps one transaction and avoids per-row partial writes |
| Failure, retry, and idempotency | ✅ Added unreadable/incompatible source test first | ✅ Failure leaves no marker; retry succeeds; completed marker is a no-op | ✅ Full source is read before destination writes |
| `st -a` root-only classification | ✅ Added store regression for untitled root and titled/untitled orphaned children | ✅ Only `parent_session_id IS NULL` root remains | ✅ Existing list/paged SQL continues to use the same durable predicate |
| Real v3 + WAL source/startup | ✅ Real-file/WAL and unprepared-v3/source-failure tests added first | ✅ Source-aware migration succeeds; unprepared v3 remains v3 and cannot restore actor | ✅ v4 restart is source-independent and root predicates ignore materialized parent |

## Active E7b Architecture Decision #7347 — Lossy One-Way Publisher

- [x] Replace publisher acknowledgement/retry/observer flow with at most one
  bounded connect/write attempt per raw event; drop failures and preserve gaps.
- [x] Validate the exact ten-event EventV2 matrix before enqueue/actor mutation.
- [x] Materialize event semantics/high-water before physical liveness; retain
  facts non-projectably until collector activation.
- [x] Keep RPC request/reply behavior while making publisher sockets one-way.
- [x] Make shutdown explicitly lossy: drop queued work, finish only naturally
  in-flight write, and send at most one goodbye attempt without waiting.
- [ ] Independent final artifact gate for #7396/#7621; separately authorized
  install/restart/live smoke remains out of scope.

Implementation checks already completed (not an independent gate): the full
Bun suite reported 148 tests passed; Rust all-target tests completed with 59
library tests plus all integration targets; typecheck, contract tests, package
dry-run, formatting, clippy, and diff checks completed successfully. The
artifact correction and independent review remain pending; do not mark this
gate complete before review.

Revision 2 adds literal production startup coverage for missing, locked,
directory-open, incompatible, and conversion-failing sources with exact v3
fingerprints and whole-migration retry; a source-independent completed-v4
daemon restart/listing check; exact root/page/legacy parity fixtures; separate
`-a` and `--all` CLI behavior tests plus interactive `a`; and bounded paging
timing assertions. Manual Cutover and Rollback remain unchecked.

Revision 3 (#7959) adds exact materialized/semantic-request row tuple
fingerprints to every populated-v3 failure assertion and an explicit
`child-0002 -> missing-parent` fixture proof. Final verify-report #7809
revision 3 is awaiting a fresh independent gate; do not mark the final gate
complete.

The earlier E7b acknowledgement/retry/observer correction tasks and evidence
below are superseded historical records. The authorized #7698 daemon-only E7/C7
work unit is complete; Manual Cutover and Rollback remain unchecked.

## Superseding Event-Only Correction — Next Session

Completed N5/N6 inventory cadence, `InventoryDue`, confirmation/degradation, SDK inventory/cost refresh, and their tests remain factual historical evidence below, but are **superseded and scheduled for removal**. C7/live cutover is not complete and MUST remain unchecked: it is blocked by this correction.

| Order | Future reviewable work unit | Scope |
|---|---|---|
| E1 [x] | Event envelope/spec changes | Raw event names/payload preservation and sequence contract. |
| E2 [x] | Plugin simplification | Remove inventory/query/resync/cost-refresh semantics; first-event binding only. |
| E3 [x] | Daemon reducer/store migration | Materialized event reducer, distinct request-ID sets, affected-root snapshot updates. |
| E4 [x] | Consumer/snapshot verification | One-second read-only Polybar; no poll-time reduction. |
| E5 [x] | Removal/migration | Remove inventory bridge/timers and migrate durable materialized state. |
| E6 [x] | Hermetic tests | Event ordering, request resolution, restart/liveness separation, snapshot atomicity. |
| E7 [x] | Authorized daemon-only live correction smoke | #7698 installed the reviewed daemon and completed the extended natural-event smoke; Manual Cutover remains unchecked because OpenCode/consumer reload was not authorized. |

### Review Workload Forecast — Event-Only Implementation

| Field | Value |
|---|---|
| Estimated changed lines | 1,200–1,800 across E1–E7; 150–350 per local commit |
| 400-line budget risk | Low per unit; High if combined |
| Chained PRs recommended | No — PRs are excluded; use local reviewable commits |

Decision needed before apply: No
Chained PRs recommended: No
400-line budget risk: Low

## Superseded Historical Record — Non-Normative (All Remaining Sections)

## Review Workload Forecast

| Field | Value |
|---|---|
| Estimated changed lines | 4,950–5,650 total; 100–360 per local commit |
| 400-line budget risk | Low per commit; High if combined |
| Chained PRs recommended | No — PRs are excluded; use local commits |
| Delivery strategy | no-PR local work-unit commits |
| Chain strategy | none |
| Primary risk | cutover source completeness; use hermetic SQLite fakes |

Decision needed before apply: No
Chained PRs recommended: No
Chain strategy: none
400-line budget risk: Low

`N*` are standalone `session-tracker` commits; `P*` are parent-dotfiles commits. Each is a green local review batch with its tests.

### Suggested Work Units

| Unit | Scope | Lines |
|---|---|---:|
| P4 | Units/install | 200 |
| N8a | Persisted OpenCode source | 180 |
| N8b | Cutoff merge/import | 250 |
| N8c | Failure/idempotency | 220 |
| N8d | Historical safety | 170 |
| N8e | Legacy removal/docs | 140 |
| P5 | Gitlink/cutover | 100 |
| C1 | Plugin entry export/load | 100 |
| C2 | IPC recovery and snapshot retry | 260 |
| C3a | Rust paging DTO/registry core | 250 |
| C3b | Rust paging RPC server operations | 340 |
| C4 | Typed CLI page aggregation/package | 240 |
| C5 | Priority-manager paged consumer | 180 |
| C6 | Safe checks and corrected-artifact install | 180 |
| C7 | Controlled restart/live evidence | 80 |

**TDD:** For every unit, write and run RED tests first, implement GREEN, then REFACTOR before its commit. Rust units run `cargo test`; TypeScript units run `bun test`.

## Phase 1: Reconciler Foundation

- [x] 1.1 **N1:** Bootstrap `Cargo.toml`; RED `src/domain.rs` fake-clock tests; GREEN/REFACTOR identity, ranking, degradation, and supersession rules.
- [x] 1.2 **N2:** RED temp-DB tests for `src/migration.rs`, `src/store.rs`, `src/import.rs`; GREEN schema, durable import, cost metadata refresh, rollback, and idempotency.
- [x] 1.3 **N3:** RED fake-adapter tests for `src/collectors/{proc.rs,kitty.rs,i3.rs}`; GREEN incarnation/window validation, monitor movement persistence, 1s/30s liveness.

## Phase 2: Daemon Protocol and Projection

- [x] 2.1 **N4 corrective:** RED Unix-socket/RPC DTO tests; GREEN bounded NDJSON, publisher dedupe, strict generic request/reply envelopes, and all RPC requests.
- [x] 2.2 **N4 corrective gate:** Test and retain validated-live-root `list_priority` SQL `status IN ('open','reopen')`; reject unbound/dead/child/closed/stash before priority ordering.
- [x] 2.3 **N5:** Corrected after the failed gate — RED reducer/restart tests; GREEN collector-validated association promotion, inventory due/consume contract, restart/overdue reconciliation, lifecycle, and snapshots.

## Phase 3: Nested Consumer Cutover

- [x] 3.1 **N6:** RED `plugin.test.ts`; GREEN `plugin.ts` bounded publisher, hello/inventory/goodbye, 2s reconciliation, and assistant-only cost refresh without DB/desktop writes.
- [x] 3.2 **N7:** RED fake-RPC/golden/package-contract tests; GREEN `bin/sessions-track`, `bin/st`, and `bin/lib/{core.ts,ui.ts,types.ts,details.ts,rpc.ts}` compatibility, launch flow, packaged runtime modules, no fallback.

## Phase 4: Parent Consumers

- [x] 4.1 **P1:** RED `ai/opencode-personal/plugins/priority-manager.test.ts` fake-RPC regression for open/reopen-only `list_priority`, swap/conflict/toast; GREEN RPC-only plugin and `tui.json` path test.
- [x] 4.2 **P2:** RED fixture BATS; GREEN `system/polybar/{polybar-session-states.sh,polybar-workspaces-designs.sh,config.ini}` 1s strict snapshot polling, generation replacement, neutral unknown/degraded rendering.
- [x] 4.3 **P3:** RED mocked BATS; GREEN `system/i3/{oc-env.sh,op.sh,oc-restore.sh,oc-launch-trio.sh,oc-jump-next.sh,oc-reset.sh,oc-reset-logs.sh,config}` RPC restore/jump/reset without state writes.

## Phase 5: Lifecycle, Removal, and Verification

- [x] 5.1 **P4:** RED install/unit parser mocks; GREEN `system/session-reconciler/{systemd/**,scripts/install.sh}` and `system/shell/bash_aliases`, including restart after nonzero/not-ready startup. P4 may proceed now; do not cut over.

### P4 Gate Correction

- [x] **P4 corrective:** RED actual-binary startup exit and cross-filesystem installer mocks; GREEN nonzero configuration/daemon-startup exit, clean-shutdown success mapping, and destination-local atomic staging/rollback. No cutover.
- [x] 5.2 **N8a:** RED fake page-reader tests in `src/import.rs`; GREEN read-only OpenCode `session` adapter using XDG path, WAL-visible transaction, and `(time_created,id)` pages of 500.
- [x] **N8a corrective:** RED valid-migration schema and raw-field fixtures; GREEN exact typed source-schema/field outcomes and a direct read-only source-mutation regression. No N8b+ work.
- [x] 5.3 **N8b:** RED cutoff/merge fixtures and temp DB tests; GREEN `src/{migration,store,import}.rs` schema metadata, inclusive cutoff, legacy-wins dedupe, defaults, and one atomic import.
- [x] 5.4 **N8c:** RED replay, malformed row, lock retry, and missing/unreadable/incompatible source tests; GREEN rollback, `cutover-backfill-v2` last-marker, three retries, and fail-closed no partial import.
- [x] 5.5 **N8d:** RED actor/projection fakes for a backfilled row; GREEN historical-only storage with no binding, semantic item, liveness, restore candidate, or snapshot slot before validation.
- [x] 5.6 **N8e:** RED no-legacy-writer/package tests; remove `bin/lib/{db.ts,schema.ts,writers.ts,trigger.ts}` and tests, then update `package.json` and `README.md` for daemon ownership.
- [x] 5.7 **P5 (reopened):** Corrected production CLI/import/RPC and installer-cutover gaps with strict-TDD hermetic proof; the separate parent gitlink delivery is authorized by task 5.10 only.
- [x] 5.8 **N9 corrective:** RED actual-binary integration tests; GREEN exact `daemon`/help/error CLI behavior, explicit fail-closed `import`, and all 13 stateful RPC DTO dispatches through the managed Unix socket with no direct database fallback.
- [x] 5.9 **P5 corrective:** RED parent installer/unit and end-to-end cutover BATS/Rust integration tests; GREEN import while OpenCode is quiesced before daemon/restore service actions, with import failure preventing service actions and an isolated legacy/OpenCode/import/daemon/RPC flow.
- [x] 5.10 **P5 final gitlink:** After 5.8–5.9 and the full relevant Rust/Bun/BATS checks passed, this final nested evidence is ready for the immediately following separate parent commit containing only the corrected gitlink.

## Query-Time Title Projection Correction

- [x] Resolve every title-bearing result through the mandatory read-only
  OpenCode source resolver, once per unique-ID batch; retain and populate the
  local title only for rollback. Missing source rows project empty titles;
  unavailable, busy, corrupt, or incompatible sources return exact
  `TITLE_SOURCE_UNAVAILABLE` / `OpenCode title source is unavailable` without a
  fallback. Initial paged requests resolve before snapshot creation, while
  cursor continuations use the stored titles. Hermetic resolver and temporary
  source-database coverage proves the contract without an active database.

## Corrective Strict-TDD Units (After P5; Before Manual Cutover)

`C1` and `C2` may proceed independently; then `C3a` → `C3b` → (`C4` and `C5` in parallel) → `C6` → `C7` → manual Cutover. Commit C3 as two local review batches (`C3a`, then `C3b`); every other C unit is one green local commit with its tests.

- [x] **C1:** RED `plugin.test.ts` entry-load/sole-export tests; GREEN `plugin.ts` default-only V1 module and testable `publisher.ts` helper; REFACTOR and commit C1.
- [x] **C2:** RED `src/{ipc.rs,service.rs,snapshot.rs}` socket tests for disconnects and retained snapshots; GREEN recoverable reply-error taxonomy, explicit fatal `ServiceError`s, counters, and 1/2/5s-then-60s snapshot retry; REFACTOR and commit C2.
- [x] **C3:** RED `src/{actor.rs,rpc.rs,service.rs}` cursor/byte-limit and exact `status.capabilities.paging_v1` `operations`/`default_limit`/`max_limit`/`max_reply_bytes` tests; GREEN immutable paged snapshots, that exact capability metadata, and `list_page`, `match_prefix_page`, `list_priority_page`, `restore_candidates_page`, and `active_kitty_targets_page` server operations with default 100/max 250 rows and `row-too-large`, `response-too-large`, `snapshot-expired`, or `invalid-cursor`; REFACTOR, commit C3a core then C3b server.
- [x] **C4:** RED `bin/lib/{rpc,core,cli}.test.ts` exact `status.capabilities.paging_v1` validation before `*_page` loops/package-contract fakes; GREEN typed cursor aggregation only after validation, bounded legacy fallback otherwise, one full retry on `snapshot-expired`, immediate failure on `invalid-cursor`, and surfaced `row-too-large`/`response-too-large` errors in `bin/lib/{rpc.ts,core.ts,cli.ts}` and `package.json`; REFACTOR and commit C4.

### C1–C4 Publisher Handoff Correction Evidence

C1–C4 remain complete; this evidence-only correction does not change any completed checkbox, begin C5, touch parent-dotfiles, install artifacts, or perform a live action. The managed bridge now waits for the actor's processing result before it acknowledges a publisher message. An Inventory received immediately after Hello and before collector validation returns structured `STALE_SOURCE` without ending the daemon; status stays queryable and a later Inventory succeeds after actor-visible `session_detail` validation. Expected stale publisher ordering is nonfatal in the service loop, while invalid/unexpected actor and service failures remain fatal. The hermetic RPC integration uses `spawn_blocking` socket transactions and actor-visible polling rather than a fixed validation sleep, and surfaces any daemon shutdown result.

See `apply-progress.md` for the strict-TDD RED/GREEN evidence and serial/parallel stress results.

- [x] **C5:** RED `ai/opencode-personal/plugins/priority-manager.test.ts` `list_priority_page` multi-page/`snapshot-expired` fakes; GREEN capability-gated ordered aggregation with default 100/max 250 rows in `priority-manager.ts` while retaining atomic `swap_priority`; REFACTOR and commit C5.
- [x] **C6:** RED mocked `system/session-reconciler/tests/install.bats` marker/artifact gates; GREEN safe corrected-artifact staging/install in `scripts/install.sh` and units, then REFACTOR and run hermetic Rust, Bun, and BATS checks before commit C6.
- [x] **C7:** RED hermetic daemon restart/readiness assertions; GREEN corrected artifacts until they pass, then—with explicit approval—restart only `session-reconciler`, verify status/snapshot/`paging_v1`, and separately wait for approval before OpenCode restart and publisher/UI verification; record evidence without completing Cutover or Rollback. #7698 completed the authorized daemon-only restart/readiness and extended natural-event smoke; OpenCode/consumer reload, Manual Cutover, and Rollback remain unchecked.

## Manual Cutover and Rollback (Never Execute Automatically)

- [ ] Cutover: only after P4 and N8a–N8e are green, then P5; stop legacy writers, install/start the daemon, verify `status` and no tracker DB open, start consumers, and reload OpenCode. No shadow mode or concurrent semantic writers.
- [ ] Rollback: stop OpenCode; stop/disable new consumers and daemon; restore parent commit/config and nested gitlink; restart legacy consumers/OpenCode against the untouched legacy DB. Never run live i3, Kitty, restore, or workspace scripts.
