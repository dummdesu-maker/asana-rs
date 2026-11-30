# asana-rs

Native Asana desktop client in Rust: GPUI for the UI, SQLite for the cache,
Tokio and reqwest for the API. One binary, no webview, no Node runtime.

Repository: <https://github.com/dummdesu-maker/asana-rs>

## Status

Working: PAT sign-in (OS keychain) with saved-account switching, project
navigation with a folded project tail, cached list and board views, detail drawer
(title, notes, assignee, section, due date), subtasks, comments, custom fields
shown in both views and editable in the drawer, optimistic writes with rollback,
60 s delta sync with jitter, an Inbox with Asana's notifications (Activity) plus
the app's own notices (System), a Catppuccin Macchiato theme, and a searchable
offline cache that survives restarts. Due dates read Yesterday/Today/Tomorrow and
are coloured red, yellow and green, otherwise the short date. Rows carry a
move-to-next-section button and keep four custom-field chips, editable on the
board. Esc closes the palette or drawer, Cmd/Ctrl+K opens the palette, and Enter
signs in, adds a subtask, posts a comment or opens the palette's best hit.

Known gap: vertical wheel scrolling works in the task list. Inbox and board
vertical scrolling are still under investigation; the board scrolls
horizontally. The tracking work lives in `app.rs` (`inbox_scroll`,
`list_scroll`) and is the first place to look.

Not implemented yet (deferred by [SPEC4](SPEC4.md#7-deferred-and-out-of-scope-v1)):
workspace switcher, My Tasks view, container-level quick add (including the `N`
shortcut), due-time editing, a user-resizable drawer, collapsible sections,
board drag-and-drop, the `component::command` palette, cross-project moves,
tags and favourites.

## Getting started on a new machine

Install [Rust via rustup](https://rustup.rs) and git first, then:

```text
git clone git@github.com:dummdesu-maker/asana-rs.git
cd asana-rs
```

HTTPS works too: `git clone https://github.com/dummdesu-maker/asana-rs.git` (no
SSH key needed). The first build pulls a large GPUI dependency tree: expect
several minutes and a few gigabytes under `target/`.

### Windows (recommended path)

The tree does not pin a toolchain. Without the Visual C++ Build Tools there is no
`link.exe`, so make the GNU toolchain the default once:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
rustup default stable-x86_64-pc-windows-gnu
```

Then build and run the optimised profile (a debug GPUI build feels sluggish):

```powershell
cargo run --profile bench-ui
```

`.cargo/config.toml` already points `TMP`/`TEMP` at `target/` for build scripts,
which is what `rusqlite` needs on Windows.

Alternatively install "Build Tools for Visual Studio" with the C++ workload and
keep the MSVC toolchain. Both work; the GNU path needs no Visual Studio.

### macOS

Install the Xcode command line tools (`xcode-select --install`) and run:

```text
cargo run --profile bench-ui
```

### Linux

The GPUI stack needs X11/Wayland, font and Vulkan headers. The CI uses:

```text
sudo apt-get install -y --no-install-recommends \
  libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev \
  libfontconfig1-dev libvulkan-dev libegl1-mesa-dev \
  libssl-dev pkg-config python3
cargo run --profile bench-ui
```

### First run

Paste a Personal Access Token into the sign-in gate. The token needs task and
project access; the Inbox's Activity source additionally needs
`notifications:read` and `notifications:write` (without them the app warns once
and the System side keeps working). Tokens are stored in the OS keychain.

For throwaway development you can skip the keychain in debug builds:

```powershell
$env:ASANA_PAT = "1/..."   # debug builds only
cargo run
```

| Variable | Effect |
|---|---|
| `ASANA_PAT` (debug only) | use this token instead of the keychain |
| `ASANA_DEBUG_OPEN_TASK=<gid>` (debug only) | open that task's drawer on start, for UI work |
| `RUST_LOG` | tracing filter, e.g. `asana_api=debug,asana_core=debug,info` |
| `TMP` | override build-script temp files; `.cargo/config.toml` sets this already |

## Repository layout

| Path | Contents |
|---|---|
| `crates/asana-api` | typed client: `data` envelopes, offset pagination, `opt_fields` presets, rate limiting, 429/412 handling, `PUT` writes |
| `crates/asana-core` | SQLite (schema v5), token store, optimistic mutation engine, delta sync, crash recovery; runs on one thread |
| `crates/asana-app` | GPUI shell: sidebar, virtualized list, board, drawer, Inbox, palette, theme |
| `specs/` | vendored OpenAPI document, trimmed copy and source provenance |
| `scripts/` | OAS trimmer and cache fixture generator |
| `SPEC4.md`, `AUDIT.md` | specification, budgets, audit log and known defects |

Useful files when reading the code: `engine.rs` (core loop),
`db.rs` (schema and queries), `client.rs` (HTTP), `protocol.rs`
(`CoreCommand`/`CoreEvent` boundary), `app.rs` (views and layout).

### Contributor invariants

- All SQLite and HTTP work stays on the core thread; the UI only sees
  `CoreEvent` values and drops events for stale view ids or containers.
- Optimistic writes persist `sync_pending` and roll back on failure.
- Every request/response body is wrapped in `{"data": ...}`; Asana has no
  `PATCH /tasks/{gid}`, so task updates use `PUT`.
- Every interactive element needs a unique `ElementId`; repeated ids panic with
  "Duplicate a11y node id".
- Overlays must be `deferred(anchored().position(...))`; absolute children of a
  root flex join its layout and create empty bands.
- Keep the `gpui-fast` feature enabled in `gpui-kit`. GPUI Fast supplies the
  wheel-to-scroll-offset path; without it the app renders but the wheel does
  nothing.

## Development loop

```text
cargo fmt-check
cargo lint
cargo test-all --locked
```

These aliases live in `.cargo/config.toml`; `cargo test --workspace` is the
fallback when nextest is not installed (`cargo install cargo-nextest --locked`).
On Windows with the MSVC toolchain unavailable, prefix the commands with
`+stable-x86_64-pc-windows-gnu`. A single test:

```text
cargo test-one -p asana-app -E 'test(the_drawer_groups_fields_by_project)'
```

See [docs/DEBUGGING.md](docs/DEBUGGING.md) for log presets, cache inspection,
the fixture recipe and the GPUI input limits.

106 tests (27 transport, 20 cache/optimistic/sync, 15 engine, 36 shell, 8 app
unit), all without a keychain or network.

## Configuration and data

| Flag | Effect |
|---|---|
| `--print-db-path` | print the resolved cache path and exit |
| `--db-path <file>` | use a specific cache database |
| `--bench-startup` | measure to the first painted cached row, print ms and RSS, exit 0 |

The cache resolves to the first writable path of:

1. `%APPDATA%\asana-rs\asana-rs\data\asana_cache.db` (Windows; ProjectDirs data dir)
2. the ProjectDirs cache dir
3. `%TEMP%\asana-rs\asana_cache.db`
4. `asana_cache.db` in the working directory

The PAT lives in Windows Credential Manager under service `asana-rs`. To start
from a clean slate, close the app and delete the database file (`--print-db-path`
tells you which one); the keychain entry is separate.

## Debugging

```powershell
$env:RUST_LOG = "asana_api=debug,asana_core=debug,asana_app=debug,info"
.\target\bench-ui\asana-rs.exe
```

Startup logs `renderer selected fast=true` — if that says `false`, the
`gpui-fast` feature did not reach the binary and wheel input will not work.

API requests are logged with method-agnostic detail; pagination truncation is
logged as `pagination truncated at the page cap` (a working-set limit, not an
error).

## Benchmark

```text
python scripts/gen_fixture.py --out bench/asana_cache.db --tasks 10000
cargo build --profile bench-ui -p asana-app
.\target\bench-ui\asana-rs.exe --bench-startup --db-path .\bench\asana_cache.db
```

Reference: 589.3 ms from `main()` to the first cached row, 65.1 MiB RSS.
Budgets ([SPEC4](SPEC4.md#11-performance-and-resource-budget-revised-to-measured-reality)):
at most 800 ms total, at most 50 ms from window-visible to first row, at most
80 MiB. The bench needs a visible window; hidden or minimised windows suppress
paint callbacks. Release builds of the GPUI stack need the Windows SDK HLSL
compiler (`fxc`), so they belong on CI; `bench-ui` inherits release
optimisations and debug assertions but not that requirement.

## Regenerating the vendored OAS

```text
python -m pip install -r scripts/requirements.txt
python scripts/trim_oas.py specs/asana_oas.yaml specs/asana_oas.trimmed.yaml
```

The trim is deterministic; CI runs it twice and compares the output byte for
byte. The pinned upstream commit and checksum are recorded in
[specs/SOURCE.md](specs/SOURCE.md).

## Documentation

- [SPEC4.md](SPEC4.md): authoritative specification, budgets and deferred work
- [AUDIT.md](AUDIT.md): code audit, fix log and remaining defects
- [docs/DEBUGGING.md](docs/DEBUGGING.md): runbook for commands, logs, cache and GPUI limits
- [specs/SOURCE.md](specs/SOURCE.md): pinned OAS commit, checksum and licence

## CI

[.github/workflows/ci.yml](.github/workflows/ci.yml) runs formatting, clippy and
the full suite on `windows-latest` and `ubuntu-latest`, and reproduces the OAS
trim byte for byte. The repository now has a GitHub remote, so the workflow runs
on pushes and pull requests to `main`. A `windows-latest` release build
(with `fxc`) is still required before SPEC4's release gate is met.

## Notes

- Asana has no `PATCH /tasks/{gid}` route; task updates use `PUT`.
- The Inbox has two sources: Asana's Notifications API (Activity) and the app's
  own session log (System). The API has no archive and no browser-push
  preference matrix, so Activity splits on read state only.
- The sidebar shows six projects (API order, most recently modified first)
  and folds the rest behind "More projects"; there is no manual pin or reorder
  yet.
- Licence: MIT OR Apache-2.0.
