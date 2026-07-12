# Apply Progress: Rust Session Reconciler

## N1: Pure Domain Reducer

**Status:** N1 and N2 are complete. Only tasks 1.1 and 1.2 are marked complete.

### Scope Delivered

- Dependency-free Rust crate and pure reducer for identity, ranking, degradation, liveness, ordering, ownership, supersession, and exact-association revocation. Superseded bindings are reducer-lifetime tombstones keyed by complete `BindingId`; N2 owns persistence/lifecycle beyond this reducer.
- No store/import, collectors, IPC/RPC, actor, snapshot, publisher, CLI, parent-dotfiles, service, or cutover work.
- N2 adds the v1 sole-writer SQLite schema, narrow metadata writes, and a read-only legacy-intent import. Its corrective matrix proves exact status/nullability/cost mapping, rollback retry/idempotency, and source immutability. It creates no collectors, IPC/RPC, actor loop, snapshot, plugin, CLI, or parent work.

### Files

| File | Action | Purpose |
|---|---|---|
| `Cargo.toml`, `Cargo.lock`, `src/lib.rs` | Added | Rust library crate. |
| `src/domain.rs` | Added | Reducer and fake-clock/table-driven unit tests. |
| `.gitignore` | Updated | Excludes Rust build output. |
| `src/{migration,store,import}.rs` | Added | Transactional v1 schema, metadata refresh, and legacy import with hermetic SQLite tests. |
| `tasks.md` | Updated | Marks tasks 1.1 and 1.2 complete. |
| `apply-progress.md` | Added/updated | Records N1 and corrective evidence. |

### TDD Cycle Evidence

| Task | Test File | Layer | Safety Net | RED | GREEN | TRIANGULATE | REFACTOR |
|---|---|---|---|---|---|---|---|
| 1.1 / N1 | `src/domain.rs` | Unit | `cargo test` baseline: 10 passed, 0 failed. | ✅ Written — Initial: six targeted commands failed on absent symbols. Ownership: owner-aware activation/location/goodbye signatures failed to compile; same-session test failed with X `Active`. Revocation: `cargo test --lib domain::tests::superseded_association_cannot_activate_again_but_a_new_incarnation_can` failed with `E0432` for missing `ActivationResult`. | ✅ Passed — The revocation target passed 1/1 after the barrier; final full suite passed 11/11. | Covers Kitty/OpenCode/session conflicts, owner-only inventory/event/location/goodbye, delayed X event, delayed X activation using a new publisher source, and a new process incarnation with the same session ID. | `cargo fmt` then `cargo test` remained green; final `cargo fmt --check` and `cargo clippy -- -D warnings` passed. |
| 1.2 / N2 | `src/{migration,store,import}.rs` | Integration (in-memory/temp SQLite) | `cargo test` baselines: 11 initial, 16 corrective tests passed. | ✅ Written — Initial test-only modules failed with `E0432` for absent symbols/dependency; corrective invalid/NULL-status test failed because NULL surfaced as a raw SQLite conversion error. | ✅ Passed — Explicit NULL-status rejection plus the exact status/cost/retry matrix pass; final full suite is 19/19. | ✅ Statuses open/closed/stash/reopen; invalid/NULL errors; NULL profile/cwd; NULL/text/blob/negative/infinite cost; failure→retry→idempotent marker; source bytes on success/failure. | ✅ Clean — `cargo fmt`, `cargo test`, `cargo fmt --check`, and `cargo clippy -- -D warnings` passed. |

### Verification

- `cargo test` — 19 tests passed; 0 doc tests.
- `cargo fmt --check` and `cargo clippy -- -D warnings` — passed.
- No live i3, Kitty, Polybar, restore, workspace, or daemon script was executed.

### Commit Boundary

1. `d3ad838ac9c74f65c567cca742c8858f3b1a3d4b` — initial domain reducer.
2. `2dc9497669814f1fe96d8bb8859b39590b2ed450` — uniqueness and publisher ownership repair.
3. This revocation correction is the third separate local commit. Its final hash is reported in the apply result because a Git commit cannot embed its own final hash in a tracked file.
4. `489b842` — initial N2 schema/store/import implementation.
5. This N2 corrective import-matrix commit has its final hash reported in the apply result.

### Remaining Next Unit

- [ ] 1.3 **N3:** RED fake-adapter tests for `src/collectors/{proc.rs,kitty.rs,i3.rs}`; GREEN incarnation/window validation, monitor movement persistence, 1s/30s liveness.

### Deviations

The verification gates found missing uniqueness, ownership, and delayed-activation invariants; this corrective N1 commit restores them without starting N2. The N1 plan was 220 lines; the actual cumulative delta is 875 changed lines (874 additions, 1 deletion), and the user explicitly approved the exception beyond 800 lines for this required repair.
