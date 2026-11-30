# Debugging asana-rs

This is the agent-facing runbook. It assumes a checkout at the repository root;
commands are cross-platform unless marked Windows.

## Gates (use these exact commands)

The workspace config in `.cargo/config.toml` defines the aliases and points
`TMP`/`TEMP` at `target/`, so a fresh Windows build needs no manual
`$env:TMP` workaround.

```text
cargo fmt-check
cargo lint
cargo test-all                 # nextest, the primary runner
cargo test-all --locked        # same, refusing a stale Cargo.lock
cargo test --workspace         # fallback when nextest is not installed
```

Run the smallest test first. Nextest filters by package and test-name
expression:

```text
cargo test-one -p asana-api -E 'test(pagination)'
cargo test-one -p asana-core -E 'test(failed_toggle)'
cargo test-one -p asana-app -E 'test(drawer)'
cargo test-one -p asana-app -E 'binary(ui)'
```

With plain cargo: `cargo test -p asana-app --test ui the_drawer_groups_fields_by_project`.

## Running the app against known data

```text
cargo run --profile bench-ui
cargo run --profile bench-ui -- --db-path bench/asana_cache.db
cargo run --profile bench-ui -- --print-db-path
```

`--print-db-path` resolves the real cache path and exits. To make a
deterministic cache for UI work:

```text
python scripts/gen_fixture.py --out bench/asana_cache.db --tasks 10000
cargo run --profile bench-ui -- --db-path bench/asana_cache.db
```

The fixture is gitignored. `--bench-startup` measures to the first painted
cached row and exits; it needs a visible window (minimised windows suppress
paint callbacks).

Debug builds have two hooks:

| Hook | Effect |
|---|---|
| `ASANA_PAT` | use this token instead of the keychain (debug builds only) |
| `ASANA_DEBUG_OPEN_TASK=<gid>` | open that task's drawer on start (debug builds only) |

Release builds only read the OS keychain.

## Logs

`RUST_LOG` is a standard tracing filter; the default is `info`.

```powershell
$env:RUST_LOG = "asana_api=debug,asana_core=debug,asana_app=debug,info"
.	argetench-uiasana-rs.exe --db-path .enchasana_cache.db
```

What to look for:

| Line | Meaning |
|---|---|
| `renderer selected fast=true` | GPUI Fast is active. `fast=false` means the `gpui-fast` feature is missing; wheel input will not work. |
| `core command command=...` / `core event event=...` | command to event timeline, at debug |
| `core phase phase=... elapsed_ms=...` | bootstrap, people, task, inbox and container phase duration |
| `asana request ok status=... method=... attempt=... elapsed_ms=... url=...` | one successful HTTP response with timing and retry count |
| `asana responded with an error` | non-2xx with method, URL, status and up to 400 body chars |
| `transport failure; retrying` | connect/timeout on an idempotent request, with attempt number |
| `sync handshake answered with a fresh token` | expected 412 on the first `/events` call |
| `pagination truncated at the page cap` | working-set limit reached (tasks: 2 pages; inbox: 1 page). Not an error. |
| `could not refresh the view` / `background load failed` | the toast/load path; the log line carries `context` and the `ApiError` |
| `event channel is full; dropping an event` | the UI is starving the core; treat as a bug |
| `could not cache ...` | a SQLite write failed; the cache and UI may diverge |

HTTP errors are mapped in `crates/asana-api/src/error.rs`: 401 clears the
stored token, 403 must not, 412 is the sync handshake, 429 carries
`retry_after`. If a toast is vague, search the log for the same `context` and
the request URL.

## Inspecting the cache

The app cache is SQLite, schema version 5 (`PRAGMA user_version`). Use the
resolved path from `--print-db-path`, or a fixture copy. The benchmark fixture
from `scripts/gen_fixture.py` deliberately uses a reduced schema
(`user_version = 1`, tasks and settings only), so do not read it as an app cache.

The bundled inspector is read-only and tolerates the reduced fixture schema:

```powershell
python scripts/inspect_db.py --db "$(cargo run --quiet -- --print-db-path)"
python scripts/inspect_db.py --db .\bench\asana_cache.db --json
```

It prints the schema version, table counts, optimistic pending tasks, and
settings; `--json` is for scripts.

Useful tables: `tasks`, `task_memberships`, `sections`, `projects`,
`stories`, `notifications`, `sync_tokens`, `app_settings`. Optimistic writes
set `tasks.sync_pending = 1` until the server confirms them; a row stuck there
after a restart is a candidate bug. Migrations run on open and are idempotent;
a database newer than the binary is rejected, not downgraded.

## GPUI limits and manual verification

`crates/asana-app/tests/ui.rs` drives the shell by feeding `CoreEvent`s and
asserting state; the kit harness does not inject keyboard, wheel or click
input. Anything that depends on real input must be checked against a running
window:

1. Launch with a fixture cache and `RUST_LOG=asana_app=debug,asana_core=debug`.
2. Confirm `renderer selected fast=true`.
3. Exercise the interaction; use `ASANA_DEBUG_OPEN_TASK` to reach a drawer
   without clicking.
4. If the view is wrong, capture the log lines and the state you expected. Do
   not claim a fix based only on `ui.rs` state tests for an input bug.

The window is 1280x800 (minimum 900x600) and titled "Asana". On Windows a
script can send wheel input with `mouse_event(MOUSEEVENTF_WHEEL)` after
bringing the window to the foreground; keep such probes out of CI (they are
coordinate-brittle and need a visible desktop).

## Failure signatures

| Symptom | First check |
|---|---|
| Sign-in gate after a working session | 401 in the log; keychain entry or `ASANA_PAT` scope |
| Empty Inbox, one warning | token lacks `notifications:read`/`notifications:write` |
| Endless "Syncing" | a container refresh failed; look for `could not refresh the view` and the request URL |
| Startup feels slow | timestamps of task/field pages; the task list is capped at 2 pages |
| Wheel does nothing | `renderer selected fast=false` (missing `gpui-fast` feature) or a scroll pane without `track_scroll` |
| Toast about a cache write | `could not cache ...` line carries the SQLite error |
| `Duplicate a11y node id` panic | two interactive elements share an `ElementId`; scope ids by surface |

## Change verification

Before calling a change done:

```text
git status --short              # only intended files
git diff --check                # whitespace/conflict markers
git diff --stat                 # review the shape of the change
cargo fmt-check
cargo lint
cargo test-all --locked
```

For a bug fix, rerun the failing test (or the reproduction) first, then the full
suite. Do not update `Cargo.lock` unless a dependency change was intended. Do
not claim a fix when only a narrower check ran; say what was executed.

## Known tooling limits

- `cargo nextest` is not part of the Rust toolchain; install it with
  `cargo install cargo-nextest --locked` or use `cargo test --workspace`.
  CI installs it explicitly.
- Release builds of the GPUI stack need the Windows SDK HLSL compiler
  (`fxc`); use `--profile bench-ui` locally.
- The OS keychain is not available in CI; tests use `MemoryTokenStore`.
- The vendored OAS trim needs Python and PyYAML:
  `python -m pip install -r scripts/requirements.txt`.
