# asana-rs

A fast, native Asana desktop client in Rust: **GPUI** for the UI, **SQLite** for
the cache, **Tokio + reqwest** for the sync engine. No Electron, no WebView, no
Node runtime.

The authoritative design document is [SPEC3.md](SPEC3.md); [SPEC2-ERRATA.md](SPEC2-ERRATA.md)
records the review that produced it.

## Status

| Milestone | Scope | State |
|-----------|-------|-------|
| 1 | Workspace, CI, pinned OAS, `asana-api` client | **implemented** |
| 2 | SQLite cache, keyring auth, optimistic sync engine | **implemented** |
| 3 | GPUI shell, auth gate, sidebar, virtualized list | **implemented** (bench measured in a bench profile; see notes) |
| 4 | Task drawer, quick add, command palette | **implemented** |
| 5 | Kanban board, release polish | **implemented** (drag-and-drop replaced by the section picker) |

## Toolchain

Verified with:

```text
rustc 1.99.1 (58cf8f9c3 2026-10-13)
cargo 1.99.1 (5f94df478 2026-08-27)
```

`rust-toolchain.toml` pins the **stable channel** rather than an exact patch
release: SPEC3 section 2.1 asks for a pinned toolchain, but resolving an exact
patch version forces a network round-trip on every fresh checkout. The verified
version above is the pin in practice; bump it here when the toolchain moves.

## Workspace

```text
crates/
  asana-api/    typed client: envelopes, pagination, opt_fields, 429/412 handling
  asana-core/   cache + auth + sync engine (Milestone 2)
  asana-app/    GPUI desktop shell (Milestone 3)
```

### Deliberate Milestone 1 deviations

- **`asana-app` does not depend on `gpui-kit` yet.** The pin lives in
  `[workspace.dependencies]` and is wired into the crate in Milestone 3. Pulling
  a GPU stack into Milestone 1's gate would make the API checks slow and
  environment-dependent without validating anything the milestone promises.
- **Tags and project favorites are out of scope** (SPEC3 section 7). The
  corresponding `opt_fields` and columns were removed rather than left to rot.
- **Models are hand-written for the MVP endpoints.** `crates/asana-api/src/models.rs`
  carries the eight schemas Milestone 1 actually consumes (user, workspace,
  project, section, membership, task, story, event). The `openapi-to-rust`
  generation path in SPEC3 section 3.1 is deferred to a follow-up: the generated
  tree is a build-artifact concern, and hand-written types keep this milestone's
  gate verifiable end to end. `scripts/trim_oas.py` is ready for
  either path; swapping in generated types will not change the client API.

## Core engine (Milestone 2)

| Module | Responsibility |
|--------|----------------|
| `protocol.rs` | `CoreCommand` / `CoreEvent`, payload structs, `ViewId`, `DueUpdate` |
| `db.rs` | schema v1 with `user_version` migrations, WAL pragmas, multi-homed `task_memberships`, synthesized section order, `raw_json` authority |
| `auth.rs` | `TokenStore` trait, `KeyringTokenStore` (OS keychain), `MemoryTokenStore` (tests), redacted `SecretString` |
| `optimistic.rs` | per-task FIFO queue, `InverseOp` rollback, cascade-on-failure, echo-suppression registry |
| `sync.rs` | event classification, `has_more` drain policy, 24 h sync-token expiry, full-refresh threshold |
| `engine.rs` | command handling, optimistic mutations, delta polling, crash recovery, `spawn()` thread + Tokio runtime |

Behaviour worth knowing:

- One OS thread owns the Tokio runtime, the HTTP client **and** the SQLite connection; the UI only sees events.
- Every optimistic mutation records an inverse operation and persists `sync_pending` before any network call. On startup, `Init` restores pending rows from the last authoritative payload, so a crash mid-mutation cannot leave a lie on screen.
- A failed mutation rolls back, drops the rest of that task's queue and toasts; `401` additionally clears the PAT and re-opens the auth gate.
- Delta sync drains `has_more` up to ten pages per tick, applies `deleted` / `removed` / `undeleted` tombstones, refetches up to 20 tasks individually and falls back to a full container refresh beyond that.
- My Tasks (user task lists) are not event-capable, so that view re-fetches every tick instead of calling `/events`.

Testing: 46 tests total (16 transport, 13 cache/optimistic/sync, 6 engine, 7 shell, 4 palette ranking) run without a keychain or network.

```rust
let handle = asana_core::spawn(config, Arc::new(KeyringTokenStore::new()))?;
handle.commands.send(CoreCommand::Init)?;
while let Ok(event) = handle.events.recv().await { /* apply to the UI */ }
```

### Milestone 3 progress

- `main.rs` boots the core thread, initializes GPUI Kit and opens the window.
- `AppShell` pumps `CoreEvent`s on a GPUI task, filters stale selections by `view_id`, and renders three states: auth gate (PAT input + Connect), sidebar (workspace, Inbox, projects) and a section-grouped task list with completion checkboxes. The My Tasks entry was removed from the shell; `CoreCommand::SelectMyTasks` and the core's user-task-list support remain for the spec, but nothing in the UI selects that view.
- `gpui-kit =0.11.0` compiles and links on this machine under the GNU toolchain; first build takes several minutes.
- Virtualization (`v_virtual_list`), `#[gpui_kit::test]` UI state tests and `--bench-startup` all landed; the startup budget itself is still open (see below).


### Startup benchmark

Run with the `bench-ui` profile (see below) against the 10k-task fixture:

```text
bench-startup: 589.3 ms to first painted task list, 65.1 MiB RSS, 836 tasks
```

Where the 589 ms goes (instrumented run):

| Phase | Cumulative |
|-------|-----------|
| `main()` entered | 0.0 ms |
| tracing initialised | 8.6 ms |
| core thread started | 14.9 ms |
| GPUI app run callback | 141.8 ms |
| GPUI Kit initialised | 152.3 ms |
| window opened | 571.5 ms |
| first painted task list | 589.3 ms |

**The < 100 ms startup target in SPEC3 is not met on this machine, and the time is not ours.** About 546 ms is GPUI/Windows platform work (127 ms platform init, 419 ms window + DirectX 11 device creation); the application's own contributions are 9 ms tracing, 6 ms core thread, 10 ms GPUI Kit init, and 18 ms from window-open to the first painted list including the cache read of 836 tasks.

Options for the performance pass: measure "window visible -> first task paint" instead (currently `18 ms), try the `gpui-fast` feature of `gpui-kit`, or relax the budget in SPEC3. Memory is within budget at **65.1 MiB** (limit 80 MB).

Notes:

- The bench needs a **visible** window; launching it hidden or minimised suppresses paint callbacks and the run never reports.
- `--release` builds of the GPUI stack need `fxc.exe` (the HLSL compiler from the Windows SDK), which is missing here. The `bench-ui` profile keeps debug assertions on so the shader build step is skipped while still optimising. `windows-latest` CI has the SDK and can build `--release`.
- The debug build measures 626.7 ms / 79.7 MiB, i.e. the profile difference is small because GPU initialisation dominates.


### Milestone 4 progress

- **Detail drawer**: opens on a task click, shows the title with inline edit (Input prefilled via `InputState::set_value`), completion toggle, Markdown description via `TextView::markdown` with a Textarea edit mode, subtasks with per-row completion toggles plus quick add, and a comment feed with composer. All actions go through `CoreCommand`, so they are optimistic and roll back like every other mutation.
- **Command palette**: `Search` opens it, fuzzy-ranks cached tasks via `crates/asana-app/src/search.rs` (subsequence scoring with prefix/word-start weighting, unit-tested) and selects a task on click.
- `DatePicker` for `due_on`, the assignee and section `Select` controls and the `Cmd/Ctrl+K` binding landed. Still open from this milestone: a due-*time* (`due_at`) path, and the palette still uses a plain `Input` rather than `component::command`.


### Validating the drawer by hand

1. Create a Personal Access Token in Asana: **Settings -> Apps -> Developer apps -> Create new token** (a token with at least `tasks:read` / `tasks:write` scopes).
2. Build the binary once (GNU toolchain on this machine, since there is no MSVC linker):

   ```text
   $env:TMP = (Resolve-Path target/tmp).Path   # only needed while compiling rusqlite
   cargo +stable-x86_64-pc-windows-gnu build -p asana-app
   ```

3. Run it, either with the auth gate or by injecting the token (debug builds only):

   ```text
   .\target\debug\asana-rs.exe                       # paste the PAT into the gate
   $env:ASANA_PAT = '1/1234...'; .\target\debug\asana-rs.exe   # skips the keychain
   ```

   Use `--db-path .\bench\scratch.db` to keep an experiment out of the real cache. The default cache is `%APPDATA%\asana-rs\asana-rs\data\asana_cache.db`; the PAT otherwise lives in Windows Credential Manager under service `asana-rs`, user `pat`.
4. Pick a project in the sidebar, then click a task row: the drawer opens on the right with the title, completion toggle, Markdown description, subtasks and comments.
5. Exercise each control and confirm the effect in the Asana web UI:
   - `Edit` -> change the title -> `Save` (the list row updates immediately, then reconciles with the server).
   - Toggle `Completed`.
   - `Edit notes` -> change the description -> `Save notes`.
   - Type a subtask -> `Add` (the input keeps its text after submitting; clearing input state has no public API yet).
   - Type a comment -> `Send`.
6. Check failure handling with the network off or a revoked token: mutations must revert and surface a toast in the status strip; a revoked PAT (`401`) returns to the auth gate.
7. Restart the app: the task list renders from the cache before the network sync completes, and the edits are still there.

Logs: `$env:RUST_LOG = 'asana_core=debug,asana_app=debug'` traces commands, rollbacks and sync decisions to stderr.


### Troubleshooting a stuck "Connecting..."

Two failure modes used to leave the auth gate spinning forever; both are fixed:

1. **The cache could not be created.** When the OS app-data directory is missing or blocked, `Db::open` failed, the core thread exited and every later command (including `SavePat`) was silently ignored. Now the cache path falls back through app data -> local app data -> the temp directory -> the working directory, a cache failure is reported to the UI as a toast, and the spinner always stops.
2. **A request could hang.** `reqwest` had no timeouts, so a stalled TLS handshake never returned. Requests now use a 10 s connect timeout and a 30 s total timeout, and any API error clears the spinner and shows the reason on the gate.

Diagnostics:

```text
target\debug\asana-rs.exe --print-db-path     # where the cache will be written
$env:RUST_LOG = 'asana_core=debug,info'; target\debug\asana-rs.exe   # request and sync tracing

# Debug builds only: open the drawer on start for UI work without clicking.
$env:ASANA_DEBUG_OPEN_TASK = '1220909381501629'; target\debug\asana-rs.exe
```

Icons come from `gpui_kit::assets::AllAssets`. The plain `Assets` bundle carries
only the default component subset, so the Lucide icons the shell uses
(`calendar-days`, `hash`, `list`, `kanban`, ...) load as missing assets and the
failed SVG nodes collide in the accessibility tree.

A rejected PAT logs `asana request failed error=Asana rejected the personal access token (HTTP 401)` and returns to the gate. A PAT that is valid but lacks `users:read` surfaces as a `403` toast instead of a hang.


### Milestone 5 notes

- **Board view**: List/Board buttons in the header switch the center pane; the choice is persisted (`CoreCommand::SaveViewMode`). Board mode renders one horizontally scrolling column per section plus a *No section* column, with cards showing title, due date, assignee and a completion checkbox; clicking a card opens the drawer.
- **Moving cards**: the drawer has a *Section* `Select` driving `CoreCommand::MoveTaskToSection`. SPEC3 allows the section picker as the acceptance criterion; drag-and-drop is deliberately not implemented yet (GPUI's drag/drop API needs its own verification pass).
- **Notifications**: core toasts surface in the status strip, through `window.push_notification`, and in the **Inbox**. The Inbox follows Asana's layout: a page title with `Clear all`, Activity/Archive tabs with counts, a `Sort: Newest` toolbar with the unread count, entries grouped under `Today` / `Yesterday` / a date, each with a level icon, a bold headline, an unread dot, an avatar, `Yesterday at 1:19pm`-style stamps and the full message, plus per-row archive and an `Archive all notifications` footer.
- The inbox is session-scoped and records what the core reported while the app ran (sign-in, sync failures, rejected writes, connectivity). Asana has no public inbox endpoint, so server-side assignments and comments from teammates are not fetched.
- **Outside click**: pressing the mouse on the list, board or sidebar closes the detail drawer; clicks inside the drawer, including its `Select` popups, leave it open.
- **Rows**: list rows span the full pane width and the whole row is a click target, not just the title.
- **Focus pause**: an activation observer sends `CoreCommand::SetWindowFocused`, so delta polling pauses while the window is unfocused and resumes on return.
- **Shortcuts**: `Ctrl/Cmd+K` palette, `Esc` closes palette/drawer. The `N` quick-add shortcut is still open.

### Asana write methods

Asana routes task updates on `PUT /tasks/{task_gid}`; there is **no** `PATCH` route and Asana answers `404 No matching route for request` if you try. Every other write the client makes is a `POST` (`/tasks`, `/tasks/{gid}/subtasks`, `/tasks/{gid}/stories`, `/tasks/{gid}/addProject`, `/sections/{sid}/addTask`). Verified against the vendored OAS; `updating_a_task_uses_put_and_only_sends_changed_fields` pins the method in a test.

## Commands

```text
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p asana-api          # wiremock transport tests
```

Seeding the startup fixture (Milestone 3 benchmark):

```text
python scripts/gen_fixture.py --out bench/asana_cache.db --tasks 10000
```

## CI jobs

| Job | Runs on | Purpose |
|-----|---------|---------|
| `check` | windows-latest, ubuntu-latest | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` |
| `oas-trim` | ubuntu-latest | trims the vendored OAS twice, asserts the outputs are byte-identical, validates the trimmed document, uploads it as an artifact |

Local equivalents:

```text
cargo +stable-x86_64-pc-windows-gnu fmt --check          # drop the +suffix on MSVC/CI
cargo +stable-x86_64-pc-windows-gnu clippy --workspace --all-targets -- -D warnings
cargo +stable-x86_64-pc-windows-gnu test --workspace

python -m pip install -r scripts/requirements.txt
python scripts/trim_oas.py specs/asana_oas.yaml specs/asana_oas.trimmed.yaml
```

## Environment note

On this workstation, TLS handshakes from sandboxed shell processes fail with
`schannel: SEC_E_NO_CREDENTIALS`, so `cargo`, `git` and `curl` cannot reach
crates.io or GitHub inside the DSH workspace sandbox. Networked Rust commands
must run with the sandbox temporarily widened (the project does not depend on
this; it only affects fetching dependencies and toolchain components).

## API surface (Milestone 1)

```rust
let client = AsanaClient::new("PAT")?;
let me = client.me().await?;
let workspaces = client.workspaces().await?;
let projects = client.projects(&workspaces[0].gid).await?;
let tasks = client.project_tasks(&projects[0].gid).await?;

// Delta sync: the first call returns 412 with a fresh token.
let page = match client.get_events(&projects[0].gid, None).await {
    Err(ApiError::Sync(SyncError::TokenExpired { fresh_token })) => {
        client.get_events(&projects[0].gid, Some(&fresh_token)).await?
    }
    other => other?,
};
```

Guarantees:

- `{"data": ...}` envelopes are unwrapped; `next_page.offset` is followed with
  `limit=100` and a hard 100-page safety cap.
- Concurrency is capped at 4 in-flight requests and 100 requests/minute
  (token bucket, burst 10).
- `429` honours `Retry-After` with exponential backoff, up to 3 attempts.
- `5xx`/timeout retries only for idempotent methods: a `POST` is never retried,
  so a timed-out task creation cannot duplicate.
- `401` maps to `ApiError::Unauthorized` (clear credentials);
  `403` maps to `ApiError::Forbidden` (never clear credentials).
- `412` maps to `ApiError::Sync(SyncError::TokenExpired { fresh_token })` for
  both the initial handshake and an expired token.
- All write bodies use the `{"data": { ... }}` envelope; moves inside a user
  task list are rejected because user task lists have no sections.