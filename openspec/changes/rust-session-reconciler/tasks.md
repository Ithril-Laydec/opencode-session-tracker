# Tasks: Rust Session Reconciler

## Review Workload Forecast

| Field | Value |
|---|---|
| Estimated changed lines | 2,750–3,200 total; 190–250 per unit (P5 ≈100) |
| 800-line batch risk | No; split any unit approaching 800 |
| Chained PRs recommended | No — sequential local commits |
| Delivery strategy | no-PR local work-unit commits |
| Chain strategy | none |
| Primary risk | desktop identity/cutover; use fakes and stop-first rollback |

Decision needed before apply: No
Chained PRs recommended: No
Chain strategy: none
400-line budget risk: Low

Units `N*` are standalone `session-tracker` commits; `P*` are parent-dotfiles commits. Each is one green local review batch; tests stay with its behavior.

### Suggested Work Units

| Unit | Scope | Lines |
|---|---|---:|
| N1 | Domain | 220 |
| N2 | Store/import | 240 |
| N3 | Collectors | 220 |
| N4 | IPC/RPC | 230 |
| N5 | Actor/snapshot | 240 |
| N6 | Publisher | 220 |
| N7 | CLI | 250 |
| P1 | Priority TUI | 210 |
| P2 | Polybar | 220 |
| P3 | i3 consumers | 250 |
| P4 | Units/install | 200 |
| N8 | Legacy/docs | 220 |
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

- [ ] 4.1 **P1:** RED `ai/opencode-personal/plugins/priority-manager.test.ts` fake-RPC regression for open/reopen-only `list_priority`, swap/conflict/toast; GREEN RPC-only plugin and `tui.json` path test.
- [ ] 4.2 **P2:** RED fixture BATS; GREEN `system/polybar/{polybar-session-states.sh,polybar-workspaces-designs.sh,config.ini}` 1s strict snapshot polling, generation replacement, neutral unknown/degraded rendering.
- [ ] 4.3 **P3:** RED mocked BATS; GREEN `system/i3/{oc-env.sh,op.sh,oc-restore.sh,oc-launch-trio.sh,oc-jump-next.sh,oc-reset.sh,oc-reset-logs.sh,config}` RPC restore/jump/reset without state writes.

## Phase 5: Lifecycle, Removal, and Verification

- [ ] 5.1 **P4:** RED install/unit parser mocks; GREEN `system/session-reconciler/systemd/{session-reconciler.service,oc-restore.service}`, `scripts/install.sh`, and `system/shell/bash_aliases`.
- [ ] 5.2 **N8:** RED no-legacy-import checks; delete `bin/lib/{db.ts,schema.ts,writers.ts,trigger.ts}` and tests, then update `package.json` and `README.md` for daemon ownership.
- [ ] 5.3 **P5:** Commit the parent gitlink update separately after N8; run `cargo test`, `cargo fmt --check`, `cargo clippy -- -D warnings`, `bun test`, `bun run typecheck`, and mocked BATS.

## Manual Cutover and Rollback (Never Execute Automatically)

- [ ] Cutover: stop/reload OpenCode; stop legacy Polybar/i3 writers and old autostart; deploy RPC-only consumers and verify no tracker DB is open; run `system/session-reconciler/scripts/install.sh` (build; install 0755 binary/0644 units; daemon-reload; enable/start; import); check `status`; start consumers, then reload OpenCode. No shadow mode or concurrent semantic writers.
- [ ] Rollback: stop OpenCode; stop/disable new consumers and daemon; restore parent commit/config and nested gitlink; restart legacy consumers/OpenCode against the untouched legacy DB. Never run live i3, Kitty, restore, or workspace scripts.
