# asana-rs — full audit

Audited at `513f8c0` (working tree clean). Documentation conformance is
audited separately in [SPEC-AUDIT.md](SPEC-AUDIT.md). The first fix batch is recorded in
[Fix log](#fix-log) at the end of this document; everything not listed there is
still open.

Method: read every module end to end
(`asana-api`, `asana-core`, `asana-app`, tests, scripts, CI), cross-checked the
vendored OAS, and re-ran the gates.

Verified green on this machine: `fmt`, `clippy -D warnings`, 43 tests
(15 api, 12 cache, 6 engine, 6 UI, 4 search). OAS trim is byte-reproducible
(`target/t1.yaml` == `target/t2.yaml`), and the write-method map matches the OAS.

Severity: **P0** data/UX corruption on the happy path · **P1** visible defect on a
normal interaction · **P2** latent bug, perf or maintainability · **P3** polish/docs.

---

## P0 — every task write drops its section

`Db::task_item` hard-codes the section to SQL `NULL`:

- `crates/asana-core/src/db.rs:823-856` — `SELECT ... NULL, 0, ...` builds
  `TaskListItem { section_gid: None, position: 0 }`.
- `crates/asana-core/src/engine.rs:674-678` — `emit_task_updated` builds every
  `TaskUpdated` from exactly that row.
- `crates/asana-app/src/app.rs:370-377` — `replace_task` overwrites the list row
  with it and calls `rebuild_rows`.
- `crates/asana-app/src/app.rs:379-410` — a row with `section_gid: None` renders
  in the trailing "no section" bucket / board column.

Impact: **any** optimistic write (completion toggle, title, notes, assignee, due,
and every rollback) makes the task jump out of its section until the next
`ViewTasksLoaded`. `MoveTaskToSection` is the worst case: `settle` fires
`emit_task_updated` right after a successful move, so the card visibly snaps back
to "No section", which is indistinguishable from the move being rejected. This is
the mechanism behind the "moved it, it came back" report, on top of the fixed
`PATCH`/404 bug.

Fix: give `task_item` a container hint (`Option<&str>`) and
`COALESCE((SELECT section_gid FROM task_memberships WHERE ...), NULL)`; pass the
engine's current container from `emit_task_updated`. `TaskCreated`
(`engine.rs:886`) uses the same helper and therefore also loses the section that
`insert_temp_task` just wrote (`db.rs:1097-1110`).

## P1 — the detail drawer never receives an authoritative update

`CoreEvent::TaskUpdated` carries `detail: Option<TaskDetail>`, but the engine
always sends `None` (`engine.rs:676`). The app's branch that would refresh the
drawer (`app.rs:308-315`) is therefore dead code.

Consequences: after `Save` on the title (`app.rs:619-637`) the drawer re-renders
from the stale `TaskDetail` and shows the **old** title; same for notes, the
completion checkbox (`app.rs:865-876`) and the due label. Only reopening the task
(`SelectTask`) shows the truth.

Fix (either): (a) `settle`/`fail_mutation` attach
`self.db.task_detail(gid, container)` when `gid` equals the task the engine last
served to `SelectTask` — the engine needs one `selected_task: Option<String>`
field for that; or (b) on `TaskUpdated` for `selected_task`, the UI re-sends
`SelectTask` (extra round-trip, still correct).

## P1 — a failed section fetch leaves the UI "Syncing…" forever

`crates/asana-core/src/engine.rs:1099-1109`: when `client.sections()` fails the
function `return`s **before** the closing
`SyncStateChanged { syncing: false }` at `engine.rs:1143-1147`. The UI renders the
sidebar footer from `self.syncing` (`app.rs:1091-1095`), so it stays "Syncing..."
until some later successful refresh. Every other failure path in that function
reaches the tail.

Fix: set `let mut result` instead of early `return`, or wrap the body so the
`SyncStateChanged { syncing: false }` is unconditional.

## P2 — latent bugs

| # | Where | Defect |
|---|-------|--------|
| 1 | `asana-api/src/client.rs:498-503` | `next_page.path` **already contains** `limit` and `offset` (OAS: *"a relative path containing the query parameters to fetch for next_page"*, example `/tasks/12345/attachments?limit=2&offset=...`). The code appends `&offset=...` again, sending the parameter twice. Same value today, so Asana tolerates it, but it is spec-invalid and will break on a stricter server or proxy. Fix: use `path` verbatim when present, else build from `offset`. |
| 2 | `asana-app/src/app.rs:338-341` | `TaskDetailLoaded` is accepted when `selected_task.is_none()`, so closing the drawer while a detail request is in flight **reopens it** on arrival. SPEC3 §4.3 says drop when `requested_gid != selected_task_gid`. |
| 3 | `asana-app/src/app.rs:1416-1430` | The root is `div().flex()` (a row) whose children include `status`, so the status strip renders as a **vertical column right of the drawer**, not below the panes. Needs an outer `v_flex`: row(sidebar, body, drawer) + status. |
| 4 | `asana-app/src/app.rs:359-366` | `self.status` is set on every toast and never cleared → the strip shows the last message forever (and duplicates every toast already shown as a notification). |
| 5 | `asana-core/src/sync.rs:82-92` | `story` events are dropped: only `task` and `section` resource types are triaged. SPEC3 §4.5 lists `story` explicitly ("a project subscription bubbles up task, subtask and story events"). New comments from other users never appear until the drawer is reopened. Fix: on a `story` event, refetch that task's stories (event `parent.gid`). |
| 6 | `asana-app/src/app.rs:267-280` | `search_index` is only filled by `SnapshotLoaded`; `TaskCreated`/`TaskUpdated`/`TaskDeleted`/`TempIdReplaced` do not maintain it, though SPEC3 §4.3 requires incremental maintenance. The palette goes stale until a refresh. |
| 7 | `asana-app/src/app.rs:320-327` | `TempIdReplaced` re-keys `self.tasks` only — not `selected_task`, `detail`, `subtasks` or `search_index` (SPEC3 §4.3: "re-keys its selection, drawer, and search index"). A drawer opened on a temp gid keeps a dead id. |
| 8 | `asana-app/src/app.rs:927-942`, `db.rs:918-937` | The "Comments" feed renders **every** story, including system stories (`assigned`, `marked complete`), which have no `text_md` → author name with an empty body. Filter to `resource_subtype == "comment"` (or render system stories as one-line activity). |
| 9 | `asana-app/src/app.rs:619-667` | `save_title` / `save_notes` send an update even when the value is unchanged → pointless PUT, echo churn, extra polls. Compare against `detail` first. |
| 10 | `asana-core/src/engine.rs:371`, `:412`, `:417-420` | No-op leftovers: `let _ = pat;`, `workspaces.clear();` (and the `mut`), and `if let Some(container) = self.container.clone() { ...; let _ = container; }`. `if self.container.is_some()` says what is meant. |
| 11 | `asana-core/src/db.rs:1164-1196` | `InverseOp::RestoreTask` restores `notes_md` but not `notes`/`html_notes`, so a rolled-back description leaves `tasks.notes` holding the rejected text; the two columns silently diverge. (Display is right — `notes_md` is what renders.) |
| 12 | `asana-api/src/client.rs:352-366` + `engine.rs:910-914` | Subtask creation (`POST /tasks/{parent}/subtasks`) includes the workspace project in `projects`. Asana documents subtask creation without a project membership; this is untested against the live API and may 400. Worth a live check before trusting inline subtasks. |
| 13 | `asana-app/src/app.rs:721-736` | `palette_results` clones **every** task name into a fresh `Vec<String>` on every render/keystroke (10k allocations for the bench fixture). SPEC3 §5.2 wants an in-memory `nucleo-matcher` index — at minimum rank over borrowed `&str`. |
| 14 | `asana-app/src/app.rs:379-410` | `rebuild_rows` clones every task into `Row` plus a fresh `row_sizes` on every core event. Acceptable at 836 rows, O(n) churn at 10k. |
| 15 | `asana-core/src/engine.rs:1378-1386` | The core loop `await`s each command, so a write **blocks** command handling **and** the poll ticker for up to the 30 s request timeout. SPEC3 §4.4's per-task FIFO queue implies concurrent keys were intended; today `OptimisticQueue` is effectively a pending flag. With one command stream this is safe, just not the described design. |
| 16 | `asana-core/src/engine.rs:266-271` | On refocus it polls unconditionally; SPEC3 §4.5 says poll on refocus only "if at least 60 s elapsed". Extra `/events` call per focus change. |
| 17 | `asana-core/src/sync.rs:124` | Poll interval has no ±10 % jitter (SPEC3 §4.5). |
| 18 | `asana-core/src/db.rs:159-165` | `CREATE INDEX idx_tasks_sync_pending ON tasks(sync_pending) WHERE sync_pending = 1` (SPEC3 §4.1) is missing. `pending_tasks()` is a full scan — fine at 10k, but the schema does not match the spec. |
| 19 | `asana-core/src/engine.rs:240` | `last_workspace_gid` is only written by `SelectWorkspace`, which the app never sends → workspace selection never persists (and there is no workspace switcher; see gaps). |
| 20 | `asana-core/src/engine.rs:507-508` | `self.view_id = self.view_id.max(view_id)`: a stale `SelectProject` would still switch the container but be stamped with the *newer* id, so the UI would accept data for the wrong container. Assign `view_id` and reject older ids instead. |

## P3 — spec mismatches, gaps and dead code

### Requirements not implemented

| SPEC3 | Requirement | Reality |
|-------|-------------|---------|
| §5.1 | Window title "Asana", 1280x800, min 900x600, icon | `main.rs:46` uses `WindowOptions::default()` — no title, no size, no minimum |
| §5.1 | Graceful shutdown: send `Shutdown`, `wal_checkpoint(TRUNCATE)` | No close hook; `CoreCommand::Shutdown` is never sent, so `engine.rs:1388` is unreachable |
| §5.1 | `--bench-startup` skips network sync | `Init` still runs; the bench just waits for the first non-empty list |
| §5.2 | Sidebar workspace `Select` | Workspace is a static `Label` (`app.rs:1055-1078`); `CoreCommand::SelectWorkspace` has no caller |
| §5.2 | Header "+ Add Task" | Missing entirely; creation is subtask-only |
| §5.2 | `N` quick-add | Missing |
| §5.2 | `Resizable` drawer | Fixed `w(px(380))` (`app.rs:946`) |
| §5.2 | Due-**time** path for `due_at` | Only `due_on` via `DatePicker`; `DueUpdate::DateTime` is never constructed, and `render_drawer` ignores `detail.due_at` (a `due_at` task shows "No due date") |
| §5.2 | List row: red overdue badge, assignee pill, subtask count | `overdue`, `num_subtasks` and `modified_at` are computed and sent but never rendered (`app.rs:1149-1158`) |
| §5.2 | Palette via `component::command` with quick actions | Plain `Input` + divs; no New Task / Sync Now / Toggle view actions |
| §5.2 | `SyncStateChanged.progress` as pages land | Always `None` (`engine.rs:1091-1095`, `1143-1147`) |
| §3.1 | Generated types in `src/generated/` | Directory does not exist; models are hand-written (documented deviation, but the spec still says generated) |
| §2.2 | `nucleo-matcher` in `asana-app` | Not a dependency; custom scorer in `search.rs` (documented in code, absent from README) |
| §4.4 | On `Init`, restore from `raw_json` **and re-fetch those GIDs** | `recover_pending` (`engine.rs:1311-1322`) restores but never refetches |
| §4.1 | `app_settings` key `last_container_gid` | Code and fixture use `active_container_gid` |
| §3.6 | `move_task_to_section(task, container, target_project, target_section)` | Extra `ContainerKind` parameter; and the `addProject` branch is unreachable from the app because the engine always passes the current project as the target (`engine.rs:977-1006`) |
| §6 M5 | CI runs `cargo build --release -p asana-app` | No release job (`ci.yml`) |

### Dead code

Nothing reachable-from-tests is flagged by `clippy`, so this list is `pub` surface
with no consumer:

| Item | Location |
|------|----------|
| `ApiError::is_retryable` | `error.rs:76-82` (unused; also counts `Asana{..}` as retryable, which is wrong for 4xx) |
| `AuthError::Encoding` | `auth.rs:54-55` |
| `asana_core::VERSION` | `lib.rs:63` |
| `timeutil::is_overdue` | `timeutil.rs:41-49` (production code uses `is_overdue_at`) |
| `Db::record_pending_mutation` / `clear_pending_mutation` and the whole `pending_mutations` table | `db.rs:1013-1032`, `db.rs:153-158` — never written, never read; crash recovery is `raw_json`-only |
| `CoreCommand::SelectWorkspace` | `protocol.rs:147-149` — no caller |
| `CoreEvent::TaskUpdated.detail` | `protocol.rs:242-245` — always `None` |
| `CoreEvent::SyncStateChanged.progress` | `protocol.rs:267` — always `None` |
| `DueUpdate::DateTime` → `DueField::DateTime` | `protocol.rs:20`, `client.rs:59-61,72-75` — unreachable, so a due time can never be set |
| `OptimisticQueue::is_busy`/`len`/`is_empty` | `optimistic.rs:114-131` — tests only |
| `EchoRegistry::len`/`is_empty` | `optimistic.rs:182-190` — tests only |
| Unread payload fields | `SearchTaskEntry.project_name/completed`, `TaskListItem.overdue/modified_at/num_subtasks/position/sync_pending`, `TaskDetail.overdue/projects/parent_gid/sync_pending`, `StoryItem.sync_pending/created_at`; `Event.gid/user/created_at/change`, `NextPage.uri` |
| `specs/asana_oas.trimmed.yaml` | 516 KB gitignored leftover in the working tree (CI regenerates it) |
| `bench/check_fixture.py`, `bench/check_methods.py` | Ad-hoc scripts outside `scripts/`, untracked and undocumented |

## Test and CI gaps

- **`crates/asana-core/tests/engine.rs:171` mocks `PATCH`**, but the client now sends
  `PUT`. `failed_toggle_rolls_back_and_reports_a_toast` still passes because
  wiremock answers 404 for the unmatched route — so the test no longer covers the
  intended `400 -> InvalidRequest` mapping, and would not catch a method
  regression. Change the matcher to `PUT`.
- No test covers `task_item` preserving `section_gid` (the P0 above).
- No test covers `next_page.path` that already carries `offset` (P2-1).
- No test asserts `syncing` returns to `false` when sections fail (P1).
- No UI test covers the drawer-reopen path (P2-2).
- **No git remote is configured** (`git remote -v` is empty), so the CI matrix has
  never executed. The Linux job in particular (GPUI link + `#[gpui_kit::test]`
  under headless `TestAppContext`) is unverified.

## Documentation drift (`README.md`)

| Line | Says | Truth |
|------|------|-------|
| 78 | "31 tests total (14 transport, 12 cache/optimistic/sync, 5 engine)" | 43 tests (15, 12, 6, + 6 UI + 4 search) |
| 91 | "Still open for M3: VirtualList, UI tests, bench" | All three landed |
| 129 | "Still open for M4: DatePicker, assignee/section Select, Cmd/Ctrl+K" | All three landed |
| 183 | "Move to section row of section buttons" | It is a `Select` dropdown |
| 116 | Broken emphasis/backtick around "`18 ms" | Markdown typo |
| 190 | Test named `updating_a_task_uses_put` | `updating_a_task_uses_put_and_only_sends_changed_fields` |

---

## Fix log

### Batch 1 — correctness and dead code

Each item below is fixed, with a regression test where the bug was behavioural.

| Audit item | Fix |
|------------|-----|
| P0 section drop | `Db::task_item(gid, container_hint)` left-joins the membership, so `TaskUpdated` keeps `section_gid`/`position`. New test `task_item_resolves_the_section_of_the_requested_container` covers a multi-homed task, an unknown container and the no-hint case. |
| P1 syncing leak | `refresh_container` folds a sections failure into the single result, so `SyncStateChanged { syncing: false }` is always emitted. |
| P1 stale drawer | The engine records `selected_task`; `emit_task_updated` attaches a fresh `TaskDetail` for it, so title/notes/assignee saves update the drawer instead of leaving pre-mutation text. |
| P2-1 pagination | `next_page.path` is used verbatim; a path that lacks `offset=` is repaired once instead of being trusted blindly. New test `uses_the_next_page_path_verbatim` asserts one `offset` and one `limit` parameter. |
| P2-2 zombie drawer | `pending_detail` records the requested gid; a response for anything else is dropped, so closing the drawer first cannot reopen it. New test `a_late_detail_response_does_not_reopen_a_closed_drawer`. |
| P2-3 status layout | The panes are a row inside a `v_flex`; the footer is a sibling below them, not a fourth column. |
| P2-4 stale status | Only warning/error text lingers in the footer and a successful refresh clears it; info/success live in notifications. |
| P2-5 story events | `classify` maps story events onto their task, and `poll_once` refetches that feed and re-emits `TaskDetailLoaded`. New test `a_story_event_refreshes_the_open_comment_feed`. |
| P2-6 palette index | `TaskCreated`/`TaskUpdated`/`TaskDeleted`/`TempIdReplaced` and every `ViewTasksLoaded` maintain `search_index` incrementally. |
| P2-7 temp id | `TempIdReplaced` re-keys the selection, drawer, subtasks and palette index. |
| P2-8 comment feed | `Db::stories` keeps only `''`/`comment`/`comment_added`, so system activity no longer renders as an empty comment. |
| P2-9 no-op writes | Saving an unchanged title closes the editor without a PUT. |
| Dead code | Removed `ApiError::is_retryable`, `AuthError::Encoding`, `asana_core::VERSION`, `timeutil::is_overdue`, `record_pending_mutation`/`clear_pending_mutation`, `EchoRegistry::len`/`is_empty`. |
| Test mock | `failed_toggle_rolls_back_and_reports_a_toast` now mocks `PUT`, so it exercises the real `400 -> InvalidRequest` rollback path again. |
| Docs | README test counts (46), the two stale "still open" lists, the section-picker wording and the test name corrected. |


### Batch 2 — polling, crash honesty, window and shutdown

| Audit item | Fix |
|------------|-----|
| P2-11 rollback columns | `InverseOp::RestoreTask` now carries `notes` and `html_notes`, and `apply_inverse` restores all three notes columns. Test `rolling_back_a_notes_edit_restores_the_stored_text`. |
| P2-13 palette churn | `search::rank` is generic over `AsRef<str>`, so the palette ranks borrowed names instead of cloning every title per keystroke. |
| P2-16 refocus polling | Refocus polls only when `poll_interval` has elapsed. Test `refocusing_does_not_poll_before_the_interval`. |
| P2-17 jitter | The core loop uses a re-armed jittered deadline (+/-10%, `sync::jittered_interval`) instead of a fixed ticker. Test `poll_jitter_stays_within_ten_percent`. |
| P2-18 missing index | Schema v2 adds `idx_tasks_sync_pending`; the migration test asserts version 2 and the index. |
| P2-19 workspace persistence | Selecting a project or My Tasks now resolves the workspace and writes `last_workspace_gid`, so the next launch has users and projects. |
| P2-20 stale stamping | `SelectProject`/`SelectMyTasks` drop a `view_id` older than the current one instead of rebinding the container. Test `a_stale_project_selection_is_dropped`. |
| SPEC 5.1 window | 1280x800 centered, 900x600 minimum, title "Asana". |
| SPEC 5.1 shutdown | The shell sends `Shutdown` when dropped; `CoreHandle::join` sends it and waits for the core thread, so `PRAGMA wal_checkpoint(TRUNCATE)` actually runs before exit. |
### Still open

- **P2 (latent/perf):** the blocking core loop (item 15) is the one design item deliberately deferred: it needs the mutation path split into prepare/await/outcome with per-task sequencing, which is a refactor of its own rather than a patch. Still open with it: unverified `projects` on subtask creation (item 12) and `rebuild_rows` cloning every row per event (item 14).
- **P3 (spec gaps):** app icon, bench skipping network, workspace switcher, "+ Add Task" and `N`, `Resizable` drawer, `due_at` path, palette via `component::command`, overdue badge/assignee pill/subtask count, sync progress, generated types, `nucleo-matcher`, refetch-on-Init, `last_container_gid` key name, release-build CI job.
- **Dead surface kept on purpose:** `DueUpdate::DateTime`, `SyncStateChanged.progress` and `SelectWorkspace` are unreachable *today* but are required by SPEC3, so they stay until the UI that consumes them lands.

## Suggested fix order

1. P0 `task_item` section hint (+ regression test) — stops tasks jumping columns.
2. P1 `syncing` leak; P1 `TaskUpdated.detail` (or UI re-select) — drawer truth.
3. P2-1 pagination verbatim `next_page.path`; P2-2 zombie drawer; P2-3/4 status strip; P2-5 story events.
4. P2-6/7 search index and temp-id re-keying; P2-8 comment filter; P2-9 skip no-op writes.
5. Dead-code sweep (P3 table), README refresh, `PATCH`->`PUT` test matcher.
6. Then the spec gaps in milestone order: window options + graceful shutdown + workspace switcher + "+ Add Task"/`N`, `Resizable` drawer + due time, palette component + quick actions, release-build CI job.
