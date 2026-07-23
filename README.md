# opencode-session-tracker

The OpenCode publisher and CLI consumer for the Rust `session-reconciler`
daemon. The daemon is the sole owner of session intent, live state, SQLite
writes, and Polybar snapshots.

## Runtime model

```text
OpenCode plugin -> bounded publisher / command RPC NDJSON -> session-reconciler
sessions-track / st -> bounded RPC NDJSON -> session-reconciler
```

- `plugin.ts` publishes best-effort OpenCode observations and exposes
  `/archive-session` and `/stash-session`. Those commands submit durable intent
  through daemon RPC before asking OpenCode to exit; the plugin never writes
  session state directly.
- `sessions-track` and `st` use daemon RPC for every session query and mutation.
  A missing daemon fails closed with `sessions-track: reconciler daemon unavailable`.
- `bin/lib/{core,ui,types,cli,rpc}.ts` preserve the CLI presentation and command
  surface. `details.ts` may read the OpenCode database **read-only** to show
  message details; it is not session-tracker state.
- The package intentionally contains no tracker SQLite wrapper, writer, schema,
  trigger, `wait_state`, or `terminal_open` ownership path.

## Requirements

- Bun >= 1.0 for the plugin and CLI.
- A running `session-reconciler` daemon with its Unix socket in
  `$SESSION_RECONCILER_RUNTIME_DIR/reconciler.sock`, or by default in
  `$XDG_RUNTIME_DIR/opencode-session-reconciler/reconciler.sock`.
- Rust/Cargo to build and test the daemon in this repository.

## Install and cutover

This package does **not** install, enable, start, or cut over the daemon.
Installation and runtime cutover remain an explicit parent-dotfiles operation.
Do not run legacy and reconciler writers concurrently.

The Rust binary accepts exactly these foreground commands:

```text
session-reconciler daemon  # foreground daemon only
session-reconciler import  # one explicit, daemon-free cutover import
session-reconciler help    # or --help; no database or socket side effect
```

`import` reads the configured legacy `session-tracker.db` and persisted OpenCode
database **read-only**, then runs the combined v2 cutover backfill. It uses
`SESSION_RECONCILER_LEGACY_DATA_PATH` and
`SESSION_RECONCILER_OPENCODE_DATA_PATH` when set; otherwise both resolve below
the normal XDG data root. It writes only
`SESSION_RECONCILER_DATA_PATH` (or the reconciler XDG default), records both
sources and `cutover-backfill-v2` atomically, retries only transient SQLite
locks, and is idempotent after that marker. It never starts a socket or daemon.

Run the explicit import only after OpenCode and every legacy writer are stopped.
Backfilled rows remain historical and non-live until normal validation. The
legacy file is preserved for rollback.

After the daemon is installed and healthy, link the consumer entry points as
needed:

```bash
ln -s "$PWD/plugin.ts" ~/.config/opencode/plugins/session-tracker.ts
ln -s "$PWD/bin/st" ~/.local/bin/st
```

## Usage

```bash
st                         # current directory
st --all                   # all projects
st --list --project ~/work # non-interactive RPC listing
st close ses_abc           # RPC mutation after prefix resolution
/archive-session           # inside OpenCode: close current session and exit
/stash-session             # inside OpenCode: stash current session and exit
```

`st --help` is available without a daemon. All other data operations require a
healthy daemon and never fall back to a database or stale state.

## Development

```bash
bun test
bun run typecheck
bun run test:contract
bun run pack:check

cargo test --locked
cargo fmt --check
cargo clippy --locked -- -D warnings
```

Tests use fake Unix daemons and temporary SQLite fixtures. They do not start a
real daemon, OpenCode, i3, Kitty, Polybar, restore, or workspace script.

## License

MIT
