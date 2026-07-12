# Apply Progress: Rust Session Reconciler

## N1: Pure Domain Reducer

**Status:** Complete. Only task 1.1 is marked complete.

### Scope Delivered

- Dependency-free Rust crate and pure reducer for identity, ranking, degradation, liveness, ordering, ownership, and supersession.
- No store/import, collectors, IPC/RPC, actor, snapshot, publisher, CLI, parent-dotfiles, service, or cutover work.

### Files

| File | Action | Purpose |
|---|---|---|
| `Cargo.toml`, `Cargo.lock`, `src/lib.rs` | Added | Rust library crate. |
| `src/domain.rs` | Added | Reducer and fake-clock/table-driven unit tests. |
| `.gitignore` | Updated | Excludes Rust build output. |
| `tasks.md` | Updated | Marks only task 1.1 complete. |
| `apply-progress.md` | Added/updated | Records N1 and corrective evidence. |

### TDD Evidence

| Scope | RED | GREEN |
|---|---|---|
| Initial N1 | Six targeted tests failed on absent domain symbols/methods. | 6 unit tests passed after minimal implementations. |
| Corrective N1 | Owner-aware activation and location/goodbye signatures first failed to compile; same-session replacement failed with X `Active`. | Kitty/OpenCode/session conflicts supersede X; non-owner inventory/event/location/goodbye return `StaleSource`; delayed X events remain rejected; successful liveness revalidation resets its deadline. |

### Verification

- `cargo test` — 10 unit tests passed; 0 doc tests.
- `cargo fmt --check` and `cargo clippy -- -D warnings` — passed.
- No live i3, Kitty, Polybar, restore, workspace, or daemon script was executed.

### Commit Boundary

Initial N1 is `d3ad838`. One separate, non-amending corrective commit contains only the domain repair and this progress update; both are independently reversible.

### Remaining Next Unit

- [ ] 1.2 **N2:** RED temp-DB tests for `src/migration.rs`, `src/store.rs`, `src/import.rs`; GREEN schema, durable import, cost metadata refresh, rollback, and idempotency.

### Deviations

The verification gate found missing uniqueness and publisher-ownership invariants; this corrective N1 commit restores them without starting N2.
