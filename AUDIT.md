# asana-rs — full audit

Two passes over the same tree.

- **First pass** — snapshot at `513f8c0`, recorded below as [Fix log](#fix-log).
  It found a P0, two P1s, twenty P2s and a list of spec gaps; two fix batches
  closed most of them.
- **Current pass** — re-read the whole tree at `fa0fe5b` and re-checked every
  first-pass claim instead of trusting the log. Three P1 defects are still live,
  three first-pass items are only half-fixed (temp-id re-key, no-op writes,
  rollback columns), one was dropped from the log entirely (P2-10) and one fix
  still has no test (the `syncing` leak). The documentation has drifted again.

Requirement citations now point at [SPEC4](SPEC4.md), which superseded the
earlier drafts and moved the unfinished shell work into its deferred section.

Method: every module read end to end (`asana-api`, `asana-core`, `asana-app`,
tests, scripts, CI), cross-checked against the vendored OAS, gates re-run, and
three suspected defects reproduced with throwaway tests rather than asserted
from reading.

Severity: **P0** data/UX corruption on the happy path · **P1** visible defect on
a normal interaction · **P2** latent bug, perf or maintainability · **P3**
polish/docs.

---

## 1. Verified state

| Check | Command | Result |
|---|---|---|
| Format | `cargo fmt --check` | clean |
| Lints | `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| Tests | `cargo test --workspace` | 55 passed, 0 failed (16 transport, 15 cache/optimistic/sync, 9 engine, 11 shell, 4 ranking) |
| Build | `cargo build -p asana-app` | clean |
| CLI | `asana-rs --print-db-path` | resolves the cache path |
| Docs (Markdown) | no link to a deleted spec except SPEC4 §8's changelog | clean |
| Docs (source comments) | 18 citations of the deleted SPEC3 in 13 files | see §7 |

The tree is otherwise unmodified: both probe test files were deleted after they
proved the P1s below.

---

## 2. P1 — three live defects

Each was reproduced, not inferred. The reproduction shows the observed value.

### P1-1 — A task that is not in the container gets appended to the list

`emit_task_updated` (`engine.rs:721-736`) re-emits **any** cached task through
`Db::task_item`, which returns a row even when the task has no membership in the
watched container — the join is a `LEFT JOIN` and `section_gid` simply comes back
`NULL` (`db.rs:866-910`, confirmed by probe: a subtask with no membership yields
`Some(TaskListItem { section_gid: None, .. })`).

The shell then appends it because `replace_task` treats "not found" as "new row",
as long as a container is selected (`app.rs:505-512`):

~~~rust
} else if self.active_container.is_some() {
    self.tasks.push(task);
}
~~~

`rebuild_rows` puts anything with `section_gid: None` into the trailing "no
section" group (`app.rs:551-553`), so the row is visible.

Two normal interactions trigger it:

1. **Toggling (or editing) a subtask in the drawer.** The subtask checkbox sends
   `ToggleTaskComplete` for the subtask gid (`app.rs:1282-1315`), the write
   settles, `emit_task_updated` fires for a gid the project list never had, and
   the subtask appears as a project row.
2. **Creating a subtask.** `TaskCreated` appends unconditionally
   (`app.rs:422-426`) and the follow-up `TaskUpdated` keeps it there.

Reproduction (shell driven directly, one project row in place, then a
`TaskUpdated` for a non-member):

~~~text
list after a subtask update = ["Real task", "A subtask"]
~~~

The row disappears on the next `ViewTasksLoaded` (refresh or poll), so it reads
as a ghost that then vanishes.

Fix: `replace_task` must only replace an existing row; creation has its own
event, and cross-container moves are deferred anyway. For belt and braces,
`emit_task_updated` can skip gids that have no membership in
`self.container`. Regression test: a `TaskUpdated` for an unlisted gid must not
change the list.

### P1-2 — A posted comment appears twice until the drawer is reopened

`add_comment` emits `StoryAdded` twice: once for the optimistic temp story
(`engine.rs:1109-1117`) and once for the server story (`engine.rs:1138-1146`).
Between them it emits `TempIdReplaced`.

The shell handles `StoryAdded` by appending (`app.rs:485-491`), but
`TempIdReplaced` re-keys only `tasks`, `subtasks`, `search_index`,
`selected_task` and `detail` (`app.rs:427-455`) — **not** `stories`. So the temp
entry stays in the feed and the server entry is appended next to it.

Reproduction (event sequence `TaskDetailLoaded` → `StoryAdded(temp)` →
`TempIdReplaced` → `StoryAdded(real)`):

~~~text
comment feed after posting = ["temp:1:hello", "st1:hello"]
~~~

Only reopening the task (a fresh `TaskDetailLoaded`) repairs the feed.

Fix: re-key `stories` in `TempIdReplaced` (replace the temp gid in place), or
drop the redundant second `StoryAdded`. Regression test: the feed length after a
full post sequence must be one.

### P1-3 — A rolled-back notes edit keeps the rejected text when the task had none

`apply_inverse` restores the three notes columns with `COALESCE`, so a **null**
snapshot value never wins (`db.rs:1218-1222`):

~~~sql
notes = COALESCE(?8, notes),
html_notes = COALESCE(?9, html_notes),
notes_md = COALESCE(?10, notes_md),
~~~

`fail_mutation` (`engine.rs:775-795`) calls this on every rejected write, so a
task that had no description and whose description edit was rejected keeps the
rejected description — permanently, until some later refresh supplies a server
value.

Reproduction (task with `notes IS NULL`, optimistic write, inverse with all
notes `None`):

~~~text
rollback notes column = (Some("rejected text"), None), detail.notes_md = "rejected text"
~~~

This is the second-pass residue of first-pass P2-11: the fix threaded the columns
through, and the existing test only covers a non-null original, so the null case
survived. Fix: assign directly instead of `COALESCE`; `InverseOp::RestoreTask`
already carries `Option` for all three. Regression test: roll back to
`(None, None, None)` and assert all three columns are null/empty.

---

## 3. P2 — latent bugs, perf and maintainability

| # | Where | Defect |
|---|-------|--------|
| 1 | `app.rs:935-968` | **Composers never clear after submit.** `add_subtask` and `send_comment` send the command and `notify`, but the `InputState` keeps its text (`set_value` is only ever used to seed the title/notes editors). Pressing Add or Send twice posts the same content twice; with P1-2 that is four visible comments. |
| 2 | `app.rs:145-149` | **No Enter/submit handling anywhere.** The shell binds only `ctrl-k`, `cmd-k` and `escape`; no `InputState` is subscribed to, so `InputEvent::PressEnter` is never seen. The PAT gate cannot be submitted with Enter, the subtask/comment composers cannot either, and the palette — which Cmd/Ctrl+K opens — has no arrow-key selection, so it cannot be driven without the mouse. |
| 3 | `app.rs:1343-1371` | **The drawer ignores `due_at`.** The due row renders `detail.due_on` only, so a task with a due *time* shows "No due date" while its list row shows the date (`due_text` at `app.rs:2672-2678` falls back to `due_at`). Same field, two answers. Fix now that `DueUpdate::DateTime` exists, or make both read one helper. |
| 4 | `app.rs:918-933` | **`save_notes` always PUTs.** The title editor compares against `detail` first (`app.rs:885-893`); the notes editor has no equivalent, so saving an unchanged description costs a write, an echo stamp and a poll of churn. First-pass P2-9 was only half-closed. |
| 5 | `app.rs:516-534` | **A view load erases the palette's project label.** `search_entry(list_row)` hard-codes `project_name: None`, and `merge_search_entry` replaces the whole entry, so the `project_name` that `Db::search_entries` supplied is overwritten on every `ViewTasksLoaded`. Palette rows lose their project subtitle until the next snapshot. |
| 6 | `engine.rs:1327-1334` | **An empty poll never advances the sync clock.** The early return emits `SyncStateChanged` but leaves `last_synced_at` at the previous *refresh*, so `poll_is_due` (`engine.rs:186-194`) stays true and every window refocus costs another `/events` round-trip — the opposite of SPEC4 §4.5. The existing refocus test passes only because it refocuses right after a refresh. |
| 7 | `engine.rs:158-162` | **Event drops are silent.** `emit` uses `try_send` on a 1024-slot channel and logs at `debug`. A dropped `SnapshotLoaded` or `AuthSucceeded` leaves a blank pane or a stuck gate, and no error surfaces. Retry or use a blocking/queued send for the terminal events. |
| 8 | `client.rs:349-398` | **Creation payloads do not match the OAS invariant.** `memberships` is emitted when `section` is set, but `TaskCreateRequest` in the vendored document declares only `followers`, `projects`, `tags`, `workspace` on top of `TaskRequestBase` — `memberships` is not a create field. When `projects` is empty and `section` is set, the body carries `"project": ""`. Unreachable from the shell today (the section is always `None`), so latent. |
| 9 | `client.rs:352-357`, `engine.rs:983-996` | **Subtasks are created with a project.** Confirmed wire body for "Add a subtask" in project `p1`: `{"data":{"name":"A subtask","projects":["p1"],"workspace":"w1"}}`. `projects` is a declared create field, so it is not a schema error, but a subtask that lands in the project list is not what the button offers — and it compounds P1-1. Needs a live check (first-pass P2-12, still open) before the inline-subtask flow can be trusted. |
| 10 | `db.rs:536-585` | **A container refresh is half-atomic.** Memberships are replaced inside a transaction, then every task row is written outside it one call at a time. A failure mid-loop commits memberships that point at rows that were never written; `task_list`'s inner join then silently hides them. |
| 11 | `db.rs:597-607` | **`delete_task` is not transactional.** Three statements (memberships, stories, task); a failure between them leaves orphans that `delete_task` is the only cleanup for. |
| 12 | `engine.rs:360-371` | **Restored container type is a guess.** `active_container_gid` is classified as a project only if it appears in the cached project list of the workspace resolved *just above*. On a first run after switching workspace the cache is empty, so a project id is restored as a user task list and the first refresh calls `/user_task_lists/{project_gid}/tasks`. Persist the kind with the gid. |
| 13 | `engine.rs:1052-1056` | **A section move inside My Tasks always fails.** The optimistic membership write and the queue entry happen before the `ContainerKind` check, so the failure path has to roll both back. The shell hides the picker there, but the command is accepted and then rejected. Reject before mutating. |
| 14 | `engine.rs:388`, `:419-429`, `:434-437` | **First-pass P2-10 is still present and was dropped from the log.** `let _ = pat;` after a match that only checks emptiness; `mut workspaces` exists solely for `workspaces.clear();`; `if let Some(container) = self.container.clone() { ...; let _ = container; }` should be `if self.container.is_some()`. |
| 15 | `engine.rs:1378-1386` | The sequential command loop is unchanged: a write blocks command handling and the poll ticker for up to the 30 s request timeout. Documented in SPEC4 §4.4 and kept as hardening, not a gate. |

---

## 4. First-pass items re-checked

Not everything in the fix log still holds. Re-verified one by one:

| Item | Status |
|---|---|
| P0 section drop (`task_item` hint) | **Fixed**, covered by `task_item_resolves_the_section_of_the_requested_container`. |
| P1 drawer truth (`TaskUpdated.detail`) | **Fixed** via `selected_task`. |
| P1 `syncing` leak | **Fixed in code, untested.** `refresh_container` folds a sections failure into one result. No test asserts `SyncStateChanged { syncing: false }` after a failing `/sections`, so the fix log's "with a regression test where the bug was behavioural" does not hold for this line. |
| P2-1 pagination verbatim | **Fixed**, one test. |
| P2-2 zombie drawer | **Fixed**, one test. |
| P2-3/4 status strip | **Fixed**; footer renders only warning/error and clears on a non-cache load. |
| P2-5 story events | **Fixed**, one test. |
| P2-6 palette index | **Fixed**, but see §3 #5 (project label lost). |
| P2-7 temp-id re-key | **Half-fixed.** Tasks, subtasks, palette, selection and detail are re-keyed; `stories` are not — that is P1-2. |
| P2-8 comment filter | **Fixed** in `Db::stories`. |
| P2-9 no-op writes | **Half-fixed.** Title only; notes still always write (§3 #4). |
| P2-10 no-op leftovers | **Not fixed and not logged as open.** See §3 #14. |
| P2-11 rollback columns | **Half-fixed.** Non-null originals restore; null originals do not (P1-3). |
| P2-12 subtask project membership | **Still open**, now with the exact body recorded (§3 #9). |
| P2-13..20 | **Fixed**, tests where behavioural. |
| P3 window/drawer/lifecycle rows | **Stale list.** The redesign closed the overdue badge, assignee pill and subtask count; SPEC4 now documents the remaining gaps as deferred rather than mismatched. |
| Dead-code sweep | **Mostly done**, but the `pending_mutations` table is still created and still listed by SPEC4 §4.1 as "optional and currently unused" — dead schema rather than dead code. |
| `PATCH`→`PUT` mock | **Fixed**; the rollback test exercises the real 400 mapping again. |
| "Unread payload fields" table | **Partly stale**: `SearchTaskEntry.project_name/completed` are rendered by the palette, and `TaskListItem.overdue/num_subtasks` are rendered by the row and card. The genuinely unused set is in §5. |

---

## 5. Dead surface and bloat

### Duplicated and redundant code

| Item | Location | Note |
|---|---|---|
| The 19-column task INSERT exists twice | `db.rs:390-426` (`write_task_row`) and `db.rs:440-476` (`upsert_task`) | ~36 duplicated lines. `upsert_task` could call a `fn write_task_row_on(conn: &Connection, task: &Task)`; a `Transaction` derefs to `Connection`, so the helper works inside the transaction. |
| `SAVEPOINT upsert_task` inside an existing transaction | `db.rs:433`, `:521-532` | The outer `Transaction` already rolls back on drop, so the savepoint, the rollback-to and the commit-on-error are 15 lines of ceremony that a plain `?` would replace. |
| `pending_mutations` table | `db.rs:156-161`, `scripts/gen_fixture.py:39` | Created by both the migration and the fixture, never written, never read. Drop it or use it. |
| `asana-app` depends on `async-channel` | `crates/asana-app/Cargo.toml:9` | No reference in `src/`; only `tests/ui.rs` uses it. Belongs in `[dev-dependencies]`. |
| `gpui-kit` listed twice | `crates/asana-app/Cargo.toml:11,18` | Intentional (the dev entry adds `test-support`) but worth a comment so it is not "tidied away". |
| Two `// ---- writes` banners | `client.rs:310,346` | Copy-paste leftover. |
| `app.rs` is one 2,769-line file | `crates/asana-app/src/app.rs` | State, command handlers, and ~1,200 lines of rendering in one `impl`. Splitting list/board/drawer/inbox/palette into sibling modules would not change behaviour and would shrink every review. |

### Unused protocol payload

Computed by core, shipped to the shell, never read there:

| Field | Note |
|---|---|
| `TaskListItem.position` | SQL ordering only. |
| `TaskDetail.parent_gid`, `.projects`, `.modified_at`, `.sync_pending` | The drawer shows none of them; `projects` is the interesting omission (the drawer cannot say which project a task is in). |
| `StoryItem.created_at`, `.sync_pending` | The feed renders no timestamp. |
| `Event.gid`, `.user`, `.created_at`, `.change` | Only `action`, `resource`, `parent` are triaged. |
| `NextPage.uri` | `path` is preferred. |
| `OptimisticQueue::is_busy`/`is_empty` | Tests only; the queue is a bookkeeping device (SPEC4 §4.4). |
| `CoreEvent::SyncStateChanged.progress` | Reserved, always `None`. |
| `DueUpdate::DateTime` → `DueField::DateTime` | Unreachable from the shell; kept on purpose for the deferred due-time UI. |

`SelectWorkspace` is still callerless, and SPEC4 §4.3/§7 now says so.

### Working-tree leftovers (gitignored, not in the repository)

`specs/asana_oas.trimmed.yaml` (516 KB), `bench/check_fixture.py`,
`bench/check_methods.py`, `asana_cache.db`, `benchscratch.db*`. `/bench` and
`specs/*.trimmed.yaml` are ignored, so none of this reaches a clone — but the
`check_*` scripts have been replaced by the CI trim verification and can go.

---

## 6. Test gaps

Closed since the first pass: `task_item` section resolution, `next_page.path`
verbatim, late detail response, stale project selection, jitter, migration v2,
rollback of a non-null notes edit, refocus interval, story-event refresh,
`PUT` rollback.

Still uncovered, ordered by how likely each is to hide a regression:

- **No engine test creates a task at all.** `CreateTask`, `TempIdReplaced` and
  the temp-row lifecycle are only exercised through the UI by hand. P1-1's second
  trigger and §3 #9's wire body both live here.
- **No test asserts the fix for the first-pass `syncing` leak** (§4).
- **No test posts a comment** end to end, which is why P1-2 survived two batches.
- **No test rolls back to null notes**, which is why P1-3 survived the P2-11 fix.
- No test for `move_task` success, failure or the rollback of the membership row.
- No UI test for `TaskUpdated` arriving for an unlisted gid (P1-1), temp-id
  re-keying, or a drawer refresh carrying a new detail.
- `palette_opens_and_closes` never opens the palette — it calls `open_palette`
  nowhere — so it only checks the default state. Rename or make it real.
- `a_stale_sync_token_forces_a_full_recrawl` asserts `event_calls >= 1`, which
  cannot fail once bootstrap has run.
- `toasts_and_mode_changes_are_applied` never asserts the mode changed.
- Transport: no `create_task`, `stories`, `subtasks` or `user_task_list` case,
  no 404 mapping case, no GET 5xx retry case, no timeout/connect case.
- Spec-listed hardening still absent: paused-clock 429 (`tokio::time::pause`), an
  API-level expired-token 412, kill-mid-mutation recovery, engine-level echo
  suppression, temp-to-real gid event.

**CI has never run** — there is no git remote — so the Linux job (GPUI link plus
`#[gpui_kit::test]` under a headless `TestAppContext`) and the OAS trim are
unverified on a real runner, and the SPEC4 Milestone 5 release build still does
not exist.

---

## 7. Documentation drift

Fixed in this pass:

| Where | Was | Now |
|---|---|---|
| This file, §4 | claimed P2-9..11 and the `syncing` fix were complete | lists the half-fixes and the dropped P2-10 |
| This file, dead-code table | listed fields the UI actually renders | narrowed to the genuinely unused set (§5) |
| This file, "verified green" line | stale 43-test snapshot presented as current | §1 states the current 55-test run |

Still wrong, and cheap to fix:

| Where | Defect |
|---|---|
| 13 source files, 18 citations | Comments and module docs still cite **SPEC3**, a file deleted in `fa0fe5b`: `asana-api/src/lib.rs:3`, `asana-api/tests/client.rs:1`, `asana-core/src/lib.rs:5`, `db.rs:1,174`, `sync.rs:3,149`, `optimistic.rs:2`, `engine.rs:283,1463`, `asana-core/tests/cache.rs:2`, `asana-core/tests/engine.rs:2`, `asana-app/src/lib.rs:1`, `main.rs:1,41`, `app.rs:515,993`, `asana-app/tests/ui.rs:1`. The section numbers still exist in SPEC4, so only the name is wrong. |
| `README.md:38` | The `--db-path` flag row closes its code span one character early, so `<file>` renders as `<file` outside the span. |
| `README.md:41` | Same defect in the `ASANA_DEBUG_OPEN_TASK` row. |
| `Cargo.toml:12` | "Pinned exactly (see SPEC3 section 1.2). The UI crates are wired in Milestone 3." — stale file and stale tense. |
| `rust-toolchain.toml:3` | "recorded in README.md (see 'Toolchain')" — the README has no such section. |
| `SPEC4.md:45` | Same defect in the benchmark procedure: the file argument is outside the code span. |
| `SPEC4.md:187` | "up to 3 attempts" while the client sends initial + 3 retries (the transport test asserts 4 requests). Say "three retries". |

---

## Fix log

### Batch 1 — correctness and dead code (snapshot `513f8c0`)

| Audit item | Fix |
|------------|-----|
| P0 section drop | `Db::task_item(gid, container_hint)` left-joins the membership, so `TaskUpdated` keeps `section_gid`/`position`. Test `task_item_resolves_the_section_of_the_requested_container` covers a multi-homed task, an unknown container and the no-hint case. |
| P1 syncing leak | `refresh_container` folds a sections failure into the single result, so `SyncStateChanged { syncing: false }` is always emitted. |
| P1 stale drawer | The engine records `selected_task`; `emit_task_updated` attaches a fresh `TaskDetail` for it. |
| P2-1 pagination | `next_page.path` is used verbatim; a path lacking `offset=` is repaired once. Test `uses_the_next_page_path_verbatim`. |
| P2-2 zombie drawer | `pending_detail` records the requested gid; a response for anything else is dropped. Test `a_late_detail_response_does_not_reopen_a_closed_drawer`. |
| P2-3 status layout | The panes are a row inside a `v_flex`; the footer is a sibling below them. |
| P2-4 stale status | Only warning/error text lingers in the footer; a successful refresh clears it. |
| P2-5 story events | `classify` maps story events onto their task, and `poll_once` refetches that feed. Test `a_story_event_refreshes_the_open_comment_feed`. |
| P2-6 palette index | Every task event and every `ViewTasksLoaded` maintains `search_index` incrementally. |
| P2-7 temp id | `TempIdReplaced` re-keys the selection, drawer, subtasks and palette index (not the comment feed — see P1-2). |
| P2-8 comment feed | `Db::stories` keeps only `''`/`comment`/`comment_added`. |
| P2-9 no-op writes | Saving an unchanged title closes the editor without a PUT (notes not covered — see §3 #4). |
| Dead code | Removed `ApiError::is_retryable`, `AuthError::Encoding`, `asana_core::VERSION`, `timeutil::is_overdue`, `record_pending_mutation`/`clear_pending_mutation`, `EchoRegistry::len`/`is_empty`. |
| Test mock | `failed_toggle_rolls_back_and_reports_a_toast` mocks `PUT`. |
| Docs | README test counts, the two stale "still open" lists, the section-picker wording and the test name corrected. |

### Batch 2 — polling, crash honesty, window and shutdown

| Audit item | Fix |
|------------|-----|
| P2-11 rollback columns | `InverseOp::RestoreTask` carries `notes`/`html_notes` and `apply_inverse` restores all three (null originals still leak — P1-3). Test `rolling_back_a_notes_edit_restores_the_stored_text`. |
| P2-13 palette churn | `search::rank` is generic over `AsRef<str>`; the palette ranks borrowed names. |
| P2-16 refocus polling | Refocus polls only when `poll_interval` has elapsed. Test `refocusing_does_not_poll_before_the_interval` (passes only right after a refresh — §3 #6). |
| P2-17 jitter | Re-armed jittered deadline (`sync::jittered_interval`). Test `poll_jitter_stays_within_ten_percent`. |
| P2-18 missing index | Schema v2 adds `idx_tasks_sync_pending`. |
| P2-19 workspace persistence | Selecting a project resolves the workspace and writes `last_workspace_gid`. |
| P2-20 stale stamping | `SelectProject`/`SelectMyTasks` drop an older `view_id`. Test `a_stale_project_selection_is_dropped`. |
| SPEC 5.1 window | 1280x800 centered, 900x600 minimum, title "Asana". |
| SPEC 5.1 shutdown | The shell sends `Shutdown` when dropped; `CoreHandle::join` waits, so `wal_checkpoint(TRUNCATE)` runs. |

---

## Still open

- **P1-1, P1-2, P1-3** above — each needs a fix plus the regression test named
  with it.
- **Hardening (SPEC4 §6.1):** parallel per-task dispatch instead of the
  sequential command loop; a live check of `projects` on subtask creation;
  `rebuild_rows` churn; page-level sync progress; cross-project move UI.
- **Deferred by SPEC4 §7:** workspace switcher, My Tasks view, container-level
  quick add and `N`, due-time editing, user-resizable drawer, collapsible
  sections, board drag-and-drop, the `component::command` palette, app icon,
  generated types, server-side inbox activity.
- **Release gate:** `cargo build --release -p asana-app` on `windows-latest` is
  not in CI, and the workflow has never run here.
- **Bloat sweep:** the duplicated INSERT, the `pending_mutations` table, the
  unused `async-channel` dependency, the stale SPEC3 citations and the two broken
  README spans.

---

## Suggested order

1. **P1-1** `replace_task` must not append; regression test on an unlisted gid.
   Fixes the subtask ghost from both directions.
2. **P1-2** re-key `stories` on `TempIdReplaced` (or stop emitting the second
   `StoryAdded`); test the post sequence.
3. **P1-3** drop the `COALESCE` from the notes restore; test the null original.
4. **P2-1/2** clear the composers after submit and wire `PressEnter`; the gate,
   both composers and the palette all benefit from one helper.
5. **P2-3/4/5** share one due-date formatter and one no-op check between the list
   and the drawer; stop erasing `project_name`.
6. **P2-6/7** advance the sync clock on an empty poll; stop dropping events
   silently.
7. **P2-8/9/10/11** creation payloads, atomic refresh and delete, honest container
   restore.
8. Bloat and docs: delete the duplicated INSERT, the savepoint, `pending_mutations`
   and the stray dependency; rename SPEC3 to SPEC4 in the source comments; fix the
   three broken code spans.
