# Tasks: Rust Session Reconciler

## Review Workload Forecast

| Field | Value |
|---|---|
| Estimated changed lines | 3,350–3,950 total; 120–260 per local commit |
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
- [ ] 5.7 **P5 (reopened):** Do not update the parent gitlink yet. Correct the production CLI/import/RPC and installer-cutover gaps below with strict-TDD hermetic proof; only then rerun the final parent-gitlink gate.
- [x] 5.8 **N9 corrective:** RED actual-binary integration tests; GREEN exact `daemon`/help/error CLI behavior, explicit fail-closed `import`, and all 13 stateful RPC DTO dispatches through the managed Unix socket with no direct database fallback.
- [x] 5.9 **P5 corrective:** RED parent installer/unit and end-to-end cutover BATS/Rust integration tests; GREEN import while OpenCode is quiesced before daemon/restore service actions, with import failure preventing service actions and an isolated legacy/OpenCode/import/daemon/RPC flow.
- [ ] 5.10 **P5 final gitlink:** After 5.8–5.9 and the full relevant Rust/Bun/BATS checks are green, commit nested final evidence first, then make one separate parent commit containing only the corrected gitlink.

## Manual Cutover and Rollback (Never Execute Automatically)

- [ ] Cutover: only after P4 and N8a–N8e are green, then P5; stop legacy writers, install/start the daemon, verify `status` and no tracker DB open, start consumers, and reload OpenCode. No shadow mode or concurrent semantic writers.
- [ ] Rollback: stop OpenCode; stop/disable new consumers and daemon; restore parent commit/config and nested gitlink; restart legacy consumers/OpenCode against the untouched legacy DB. Never run live i3, Kitty, restore, or workspace scripts.
