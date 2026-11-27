# asana-rs

Native Asana desktop client in Rust: GPUI for the UI, SQLite for the cache,
Tokio and reqwest for the API. One binary, no webview, no Node runtime.

## Status

Working: PAT sign-in (OS keychain), project navigation, cached list and board
views, detail drawer (title, notes, assignee, section, due date), subtasks,
comments, custom fields (Priority, Status) shown in both views and editable in
the drawer, optimistic writes with rollback, 60 s delta sync with jitter, an
Inbox with Asana's notifications (Activity) plus the app's own notices (System), a
Catppuccin Macchiato theme, and a searchable offline cache that survives restarts.
Due dates read Yesterday/Today/Tomorrow and are coloured red, yellow and green,
otherwise the short date. Rows carry a move-to-next-section button and keep four
custom-field chips, editable on the board; the drawer scrolls. Esc closes the palette or
drawer, Cmd/Ctrl+K opens the palette, and Enter signs in, adds a subtask, posts a
comment or opens the palette's best hit.

Not implemented yet (deferred by [SPEC4](SPEC4.md#7-deferred-and-out-of-scope-v1)):
workspace switcher, My Tasks view, container-level quick add (including the `N`
shortcut), due-time editing, a user-resizable drawer, collapsible sections,
board drag-and-drop, the `component::command` palette, cross-project moves,
tags and favourites.

## Build and run

Requires Rust stable (verified 1.99.1). No toolchain is pinned by the tree, so
`cargo` uses your rustup default. On Windows, the MSVC default needs the Visual C++
Build Tools (for `link.exe`); without them, make the GNU toolchain the default:

~~~text
rustup default stable-x86_64-pc-windows-gnu
$env:TMP = (Resolve-Path target/tmp).Path      # only while building rusqlite
cargo run --profile bench-ui                   # optimised; far smoother GUI
~~~

Equivalently, name the toolchain per command:
`cargo +stable-x86_64-pc-windows-gnu run --profile bench-ui`. The `bench-ui`
profile inherits release optimisations without the release profile's `fxc`
requirement.

Paste a Personal Access Token into the sign-in gate. Debug builds can bypass the
keychain with `ASANA_PAT`; release builds only read the OS keychain.

## Configuration

| Flag or variable | Effect |
|---|---|
| `--print-db-path` | print the resolved cache path and exit |
| `--db-path <file>` | use a specific cache database |
| `--bench-startup` | measure to the first painted cached row, print ms and RSS, exit 0 |
| `ASANA_PAT` (debug only) | use this token instead of the keychain |
| `ASANA_DEBUG_OPEN_TASK=<gid>` (debug only) | open that task's drawer on start, for UI work |
| `RUST_LOG` | tracing filter, e.g. `asana_api=debug,asana_core=debug,info` |

The default cache is `%APPDATA%\asana-rs\asana-rs\data\asana_cache.db`, falling
back to local app data, the temp directory, then the working directory. The PAT
is stored in Windows Credential Manager under service `asana-rs`, user `pat`.

## Architecture

| Crate | Responsibility |
|---|---|
| `asana-api` | typed client: `data` envelopes, offset pagination, `opt_fields` presets, rate limiting, 429/412 handling, `PUT` writes |
| `asana-core` | SQLite schema v2, token store, optimistic mutation engine, delta sync, crash recovery; runs on one thread |
| `asana-app` | GPUI shell: sidebar, virtualized list, board, drawer, Inbox, palette |

Invariants: all SQLite and HTTP work stays on the core thread; the UI only sees
`CoreEvent` values; optimistic writes persist `sync_pending` and roll back on
failure; every write body is wrapped in `{"data": ...}`; the UI drops events
for stale view ids and containers.

## Tests

~~~text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
~~~

106 tests (27 transport, 20 cache/optimistic/sync, 15 engine, 36 shell, 8 app unit),
all without a keychain or network.

## Benchmark

~~~text
python scripts/gen_fixture.py --out bench/asana_cache.db --tasks 10000
cargo +stable-x86_64-pc-windows-gnu build --profile bench-ui -p asana-app
.\target\bench-ui\asana-rs.exe --bench-startup --db-path .\bench\asana_cache.db
~~~

Reference machine: 589.3 ms from `main()` to the first cached row, 65.1 MiB RSS.
Budgets ([SPEC4](SPEC4.md#11-performance-and-resource-budget-revised-to-measured-reality)):
at most 800 ms total, at most 50 ms from window-visible to first row, at most
80 MiB. The bench needs a visible window; a hidden or minimised window suppresses
paint callbacks. Release builds of the GPUI stack need the Windows SDK HLSL
compiler, so they belong on CI.

## Documentation

- [SPEC4.md](SPEC4.md): authoritative specification, with budgets, deferred work and a changelog of the corrections
- [AUDIT.md](AUDIT.md): code audit, fix log and remaining defects
- [specs/SOURCE.md](specs/SOURCE.md): pinned OAS commit, checksum and licence

## CI

[.github/workflows/ci.yml](.github/workflows/ci.yml) runs formatting, clippy and
the full suite on Windows and Ubuntu, and reproduces the OAS trim byte for byte.
No git remote is configured in this checkout, so the workflow has not run here; a
`windows-latest` release build is still required before SPEC4's release gate is
met.

## Notes

- Asana has no `PATCH /tasks/{gid}` route; task updates use `PUT`.
- The Inbox has two sources: Asana's Notifications API (Activity) and the app's
  own session log (System). Activity needs a token with `notifications:read` and
  `notifications:write`; a token without them shows a one-time warning and the
  System side keeps working. The API has no archive and no browser-push
  preferences, so Activity splits on read state only.
- Licence: MIT OR Apache-2.0.
