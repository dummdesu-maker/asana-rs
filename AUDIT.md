# asana-rs — full audit

Audit history. The first two passes are history; the third is the one that
changed the code. Later passes are recorded in the fix log.

- **First pass** — snapshot `513f8c0`. Found a P0, two P1s and twenty P2s.
- **Second pass** — snapshot `fa0fe5b`. Re-checked every claim, found three live
  P1s that the first fix batches had missed, and reproduced each one before
  writing it down.
- **Third pass** — fixed all three P1s, the reachable P2s, and the bloat and
  documentation they were hiding behind. This document records what changed,
  what is verified now, and what is left.

Requirement citations point at [SPEC4](SPEC4.md), the only specification in the
tree.

Severity: **P0** data/UX corruption on the happy path · **P1** visible defect on
a normal interaction · **P2** latent bug, perf or maintainability · **P3**
polish/docs.

---

## 1. Verified state

| Check | Command | Result |
|---|---|---|
| Format | `cargo fmt-check` | clean |
| Lints | `cargo lint` | clean |
| Tests | `cargo test-all --locked` | 114 passed, 0 failed |
| Build | `cargo build -p asana-app` | clean |
| CLI | `asana-rs --print-db-path` | resolves the cache path |
| Docs | no citation of a deleted spec, no broken code span | clean |

Suite split: 28 transport, 20 cache/optimistic/sync, 16 engine, 39 shell, 11 app
unit (4 ranking, 4 Inbox labels, 1 field-chip label and 2 annotation-colour
checks).

---

## 2. The three P1s — fixed

Each was reproduced before it was fixed, and each now has a regression test that
fails on the old code.

| # | Defect | Fix | Test |
|---|--------|-----|------|
| P1-1 | A task the container does not list was **appended** to the list. `TaskUpdated` fires for every settled write, including subtasks and tasks homed elsewhere, and `replace_task` treated "not found" as "new row". Triggered by ticking a subtask in the drawer, and by creating one. | `replace_task` only replaces; `TaskCreated` inserts only when the event names the container the pane is showing; subtask creation no longer claims a project membership or sends `projects`. | `a_task_update_for_an_unlisted_task_does_not_add_a_row`, `creating_a_subtask_keeps_it_out_of_the_project_list` |
| P1-2 | A **posted comment appeared twice**: the engine emits `StoryAdded` for the optimistic temp story and again for the server story, and `TempIdReplaced` re-keyed tasks, subtasks, palette, selection and detail — but not the feed. | `TempIdReplaced` re-keys stories too, and `StoryAdded` upserts by gid instead of appending. | `posting_a_comment_renders_it_once`, `posting_a_comment_leaves_one_copy_in_the_feed` |
| P1-3 | A **rolled-back notes edit kept the rejected text** when the task had no description: `apply_inverse` restored with `COALESCE`, so a null snapshot never won. | All three notes columns are assigned from the snapshot. | `rolling_back_an_empty_description_clears_the_rejected_text` |

---

## 3. P2s — fixed in this pass

| Defect | Fix |
|--------|-----|
| Composers kept their text after Send, so a second click posted the same comment or created the same subtask again | Both composers clear before the round-trip; the optimistic row is the feedback |
| No Enter handling anywhere: the PAT gate, both composers and the palette could not be driven from the keyboard | Input subscriptions record the intent; the next render, which has a window, signs in, creates, posts or opens the palette's best hit |
| The drawer showed "No due date" for a task with a due *time* while its row showed the date | One `due_label` helper feeds the list, the board and the drawer |
| Saving an unchanged description cost a PUT, an echo stamp and a poll | `save_notes` compares against the drawer before writing, like the title editor |
| A view load erased the palette's project label (`search_entry` hard-codes `None` and the merge replaced the entry) | The merge keeps the indexed project name when the incoming entry has none |
| An empty poll never advanced `last_synced_at`, so every refocus paid for another `/events` call | A poll with no events still records the sync |
| A dropped event was logged at `debug` on a 1024-slot channel | Full channel warns; capacity is 4096 |
| The restored container type was guessed from the project cache and could resolve a project as a user task list | `active_container_kind` is persisted with `active_container_gid`; the old heuristic only runs for caches written before it |
| A section move inside My Tasks was accepted, written optimistically, then rejected and rolled back | Refused before the optimistic write, with a warning toast |
| `memberships` was sent on create with an empty project gid when no project was known (the field is declared on `TaskBase`, marked read-only but described as create-only) | Emitted only with a real project, and only when a section was asked for |
| A created subtask appeared nowhere until the drawer was reopened: it is not a list row, and nothing refreshed the parent's drawer | The engine re-emits the parent's detail payload when a subtask it owns is created |
| A next-page response without a `path` rebuilt the URL from the endpoint alone, dropping the caller's query (the `archived` filter, `opt_fields`) on page two | The rebuild keeps the original query and appends `limit` and `offset` |
| A container refresh committed memberships and then wrote task rows one call at a time; `delete_task` ran three statements | Both are single transactions; the row writer takes the connection |
| Leftover no-ops in `bootstrap`: `let _ = pat;`, `workspaces.clear();` and `if let Some(container) = ... { let _ = container; }` | Removed |
| `Db::today_local` was dead | Removed |

---

## 4. OAS and the trim

The vendored document is byte-identical to what [specs/SOURCE.md](specs/SOURCE.md)
records: 3,486,286 bytes and SHA-256
`48609ae9b7e203fc352cc47f72ac8804aba491ddf1409ec873480f2278ae6131`, 192 paths and
304 schemas. Two runs of the trimmer are still byte-identical and the copy in the
tree matches.

Three defects in the trimmer, all of the same shape: a closure over `$ref` sees
only references, so everything else that points at a definition by name was
dropped.

| Defect | Effect | Fix |
|--------|--------|-----|
| `components/securitySchemes` dropped while all 24 kept operations still required `personalAccessToken` and `oauth2` | The trimmed document was invalid OpenAPI: every operation referenced schemes it did not define | The root `security` block and both schemes are copied, and the trimmer refuses to write a document whose requirements name a missing scheme |
| Root `tags` dropped while 8 operation tag names were still used | Operations were filed under tags the document never declared | Only the definitions the kept operations use are kept, and the match is verified |
| `/projects/{project_gid}` kept wholesale, briefly dropped | Its unused `PUT` and `DELETE` rode along | The path is back, `GET` only |
| Selection was per path, so every method on a kept path came along | Selection unit did not match the client: a request to drop one method dropped the whole path | Selection is per operation (`KEEP_OPERATIONS`) |

The keep list is now a **development superset**: the 17 operations the client
calls today plus 24 more that its next features are expected to need (project
detail, section create/rename, filtered task list, task delete and duplicate,
followers, dependencies, tags, favourites, comment edit/delete, project members,
task counts, server typeahead, and the Notifications API). The superset keeps `DELETE /tasks/{task_gid}`
on purpose: task deletion is deferred, not cancelled, and the generated client
only grows when one of these is wired up.

The trim now produces **40 paths and 113 components** (86 schemas, 19 parameters,
6 responses, 2 security schemes), **12 tags**, about 842 KB. CI runs it twice,
compares, and asserts the schemes and tag declarations on the artifact.

Nothing the client parses was cut: every response schema it relies on is present
(`TaskResponse`, `TaskCompact`, `ProjectCompact`, `UserCompact`,
`WorkspaceCompact`, `SectionCompact`, `StoryCompact`, `EventResponse`,
`EmptyResponse`, `NextPage`, `ErrorResponse`).

Two facts the document itself gets wrong, both now written down in
`specs/SOURCE.md` and worked around in the client:

- **Compact schemas do not declare `opt_fields` additions.** The project list is
  typed as `ProjectCompact`, which has no `archived` or `color`, yet the endpoint
  returns them when asked and also accepts an `archived` filter. The client now
  passes `archived=false` (pinned by
  `listing_projects_filters_archived_server_side`) instead of trusting the field.
- **`TaskBase.memberships` is marked `readOnly`** while its description calls it
  create-only and the way to place a new task in a section. The client sends it
  only for a real project, on create, for section placement.

Still out, because no plausible near-term feature needs them and they are large
surfaces: custom fields and their settings, attachments, webhooks, portfolios,
goals, teams, time tracking, records, exports and the AI/audit endpoints. Adding
one is a line in `KEEP_OPERATIONS`; the trimmer checks the closure and the
document invariants on its own.

---

## 5. Still open

| # | Where | Item |
|---|-------|------|
| 1 | `engine.rs` command loop | Writes are serialized: a slow request blocks the next command and the poll for up to the 30 s timeout. SPEC4 §4.4 keeps parallel per-task dispatch as hardening, not a gate. |
| 2 | `app.rs rebuild_rows` | Clones every task into rows on each core event. The unchanged check avoids new row sizes, but the clone is O(n) at the 10k-task scale. |
| 3 | `engine.rs` `emit` | A full channel still loses the event. It now warns, but there is no delivery guarantee for terminal events such as `SnapshotLoaded`. |
| 4 | Protocol payload | Computed and shipped but unread by the shell: `TaskListItem.position`, `TaskDetail.parent_gid/.projects/.modified_at/.sync_pending`, `StoryItem.created_at/.sync_pending`, `Event.gid/.user/.created_at/.change`, `NextPage.uri`. `projects` is the interesting one: the drawer cannot say which project a task is in. |
| 5 | Protocol, reserved | `DueUpdate::DateTime`, `SyncStateChanged.progress` and `SelectWorkspace` are unreachable but specified; they stay until the UI that consumes them lands. |
| 6 | `optimistic.rs` | `is_busy`/`is_empty` are test-facing bookkeeping; the queue is not a concurrency mechanism. |
| 7 | `app.rs` | One 2,800-line file holding state, handlers and ~1,200 lines of rendering. Splitting list/board/drawer/inbox/palette into sibling modules is behaviour-neutral. |
| 8 | Working tree (gitignored) | `specs/asana_oas.trimmed.yaml` (842 KB, regenerated by CI), `bench/check_fixture.py`, `bench/check_methods.py`, `*.db`. None reaches a clone; the `check_*` scripts are superseded by the CI trim verification. |
| 9 | CI | The workflow is configured but has no verified run evidence here: the Linux job, the OAS trim and the SPEC4 Milestone 5 release build remain unverified. |
| 10 | Inbox | Activity covers Asana's notifications and System keeps the app log; what is left is a category filter over `story_resource_subtype` (SPEC4 §6.1), not plumbing. |

### Test gaps

Closed in this pass: echo suppression, an expired-token 412, the `Retry-After`
delay, a real palette open and Enter, an unlisted task never becoming a row, one
row per posted comment, the cleared composer, the Enter-to-render hand-off,
subtask creation and its parent drawer refresh, the next-page query rebuild, the
archived filter, and the recrawl assertion (it now checks the container refetch,
not just a request count).

Still uncovered:

- A plain task **creation** end to end (only subtask creation is covered).
- `move_task` success, failure and rollback — including the new My Tasks refusal.
- Kill-mid-mutation recovery, the temp-to-real gid event, and page-level progress.
- Arrow-key selection in the palette.
- `a_stale_sync_token_forces_a_full_recrawl` is stronger but still asserts counts
  rather than the final token only.

---

## Fix log

### Third pass — batch 1 (`2e9d36c`): the three P1s

`replace_task` no longer appends; `TaskCreated` only inserts into the container
it names; `create_task` treats a subtask as owned by its parent (no optimistic
membership, no `projects` on the wire); `TempIdReplaced` re-keys the comment
feed and `StoryAdded` upserts by gid; the rollback assigns the notes columns
instead of `COALESCE`-ing them. Tests as listed in §2.

### Third pass — batch 2 (`726d2b6`): shell and cache

Composers clear and Enter routes through a recorded intent; one due label for
list, board and drawer; unchanged notes are not written; the palette keeps its
project label; an empty poll counts as a sync; `write_task_row_on` is the single
row writer and `upsert_task`, `replace_container_tasks` and `delete_task` are
each one transaction. The duplicated INSERT, the redundant savepoint and the two
copy-paste section banners are gone.

### Third pass — batch 3 (`5cd7247`): persistence, refusals and tests

The container kind is stored with its gid; a My Tasks section move is refused
before mutating; event drops warn and the channel is roomier; the suite gains
echo, expired-token, Retry-After, palette-Enter and view-mode coverage.

### Fifty-fifth pass — chips use the colour Asana sent

The API was already returning a colour for every enum value, and the cache kept
it (741 distinct values, none with a missing colour where the definition had
one). The renderer threw most of them away: `theme::annotation` knew the basic
names but not Asana's compound ones, so `yellow-orange`, `yellow-green`,
`blue-green`, `cool-gray`, `indigo` and `hot-pink` all fell through to grey.
About 1,400 cached values were affected, including "In Progress" and "Completed"
on the common Task Progress field. Every name now maps to its own palette
colour, with the six compounds getting blended shades. Due dates are untouched
because they do not use this function. `every_annotation_has_its_own_colour`
and `neighbouring_annotations_stay_distinct` cover all twenty names.

### Fifty-fourth pass — a section header folds its tasks

The list already painted a 40 px section header with a chevron and a count, but
the chevron was decoration. A header now toggles a per-section folded set: the
header stays, its tasks leave the row list, row sizes are rebuilt and the chevron
points right. Folding one section leaves the others alone, and unfolding restores
only that section. The header's count id is scoped by section gid, so two
sections with the same count no longer share an a11y id.
`a_section_folds_its_tasks_in_the_list` covers fold, unfold and the untouched
neighbour.

### Fifty-third pass — the drawer shows the project's fields

`field_definition` builds a definition with an empty `projects` list, and the
merge only added the project when that list differed from the incoming one. It
always differed nowhere, so workspace library fields never gained attribution,
and empty attribution was read as "belongs everywhere". The drawer therefore
filled its rows from the first workspace fields instead of the project's own
settings, and stopped at six. The merge now records the setting's project
unconditionally, and empty attribution means "not read yet", not "global": the
drawer, list and board only show a field under a project whose settings declare
it, and the drawer shows every declared field rather than six. Task lists keep
their fields because the task itself scopes them. `fields_wait_for_their_project_attribution`
and `a_project_setting_attributes_a_workspace_field_to_its_project` cover both
halves.

### Fifty-second pass — an unset field says so

The drawer lists every field its projects declare, and the forty-seventh pass
gave unset ones an empty chip so they stay visible and clickable. An empty label
in a grey rounded pill is indistinguishable from a loading skeleton, so unset
fields now read "Not set". `an_unset_field_chip_says_not_set` covers empty and
whitespace-only values.

### Fifty-first pass — the inbox and board columns scroll

The inbox's scrolled column measured 3745 px inside a 900x600 window because the
shell's top-level flex rows kept `min-height: auto`; bounding them with
`min_h(px(0.))` let the viewport size the scroll area. Board columns had lost
their vertical scroll container altogether, so each section body got its own
tracked scroll handle. `wheel_scrolls_the_inbox` and
`wheel_scrolls_a_board_column` reproduce both before the fix.

### Fiftieth pass — tracked native scrolling, proven with real input

The fast renderer alone was not enough: the component scrollbar wrapper claims
the wheel through `ScrollBounce`, and its content could not always overflow, so
nothing moved. The panes now use the renderer's own tracked-scroll path —
`overflow_y_scroll()` plus a `ScrollHandle` — and the task list passes its
`VirtualListScrollHandle` to the virtual list itself.

`renderer selected fast=true` is logged at startup, and a scripted Win32 wheel
over the live window moved the task list by 78 px per tick (eight ticks,
`0 → -624px`), which is the first end-to-end confirmation that wheel input
scrolls content in this build.

### Forty-ninth pass — the renderer was the scroll engine

Instrumentation proved wheel events reach the shell (`Lines(0,-3)`), so delivery
was never the problem. Reading the renderers showed why the panes ignored them:
gpui-kit's default (gpui-pre) has no wheel-to-scroll-offset path at all — the
`paint_scroll_listener` that applies deltas exists only in the `gpui-fast`
renderer. Enabling `gpui-kit`'s `gpui-fast` feature gives the app that path
alongside its retained-mode speedups; every earlier layout change was chasing a
missing engine rather than a missing style.

### Forty-eighth pass — scroll areas that actually overflow

Native `overflow_y_scroll` proved inert here: in this build the wheel is handled
by gpui-base's `ScrollBounce`, which the component scrollbar wrapper provides. The
reason even that wrapper did not move was content sizing — the scrolled element
kept `h_full`/`size_full`, so the wrapper's content could never exceed the
viewport, and per-column wrappers shared one caller id. Panes are back on the
component wrapper; the board keeps one scroll area for both axes with
auto-height columns instead of nested per-column scroll areas.

### Forty-seventh pass — scroll handles, stamps, empty chips

Scroll state in gpui lives in a `ScrollHandle`, not in the overflow style; the
panes now hold handles in the shell and attach them with `track_scroll`, which is
what actually moves the content on wheel input (drawer, inbox, list and each
board column).

Comments show their creation time beside the author. The drawer lists every field
a project declares, including ones with no value yet, so an unset chip is visible
instead of missing. The sidebar footer gets an explicit height and padding so the
sync status and settings gear cannot be squeezed out.

### Forty-sixth pass — native scrolling, folded projects, rich notes

The drawer, inbox, list and board columns used the component scrollbar wrapper,
which did not receive the wheel on Windows; they now use gpui's native
`overflow_y_scroll()` with explicit ids, so the wheel scrolls the pane itself.

A task's non-active project groups start collapsed when a project is open (My
Tasks leaves them alone). Saving the description now converts the drawer's
Markdown to `html_notes`, so bullets and emphasis survive the round trip instead
of becoming plain text in Asana.

### Forty-fifth pass — first paint before attribution

Startup spent ~7 s in five serial task pages and another ~1.2 s fetching field
settings *before* the first view was emitted. Task lists now cap at two pages
(200 rows), and field attribution runs after `ViewTasksLoaded`, so the list paints
as soon as sections + tasks are cached; chips fill in when `CustomFieldsLoaded`
arrives. `let result = match …; result` was also collapsed so clippy's
`let_and_return` stays quiet.

### Forty-fourth pass — batched Inbox

Inbox rows are also rendered in batches of 60 with **Show N more**, matching the
board columns and the project list, so a long history cannot build hundreds of
rows per frame.

### Forty-third pass — real scrolling, batched rendering

The Inbox could not scroll: its rows sat in a `flex_1` child without `min_h(0)`,
so the child grew with the content instead of overflowing. The board had the
opposite problem: columns grew past the viewport and nothing scrolled them. Each
column is now a fixed-height pane with its own vertical scroll while the board
scrolls sideways.

Rendering is batched like a virtual list, without needing per-row measurement:
the board draws 60 cards per column and a **Show 60 more** button, and the
expanded project list draws 60 entries with **Show more projects (N)**. The task
list was already virtualised with `v_virtual_list`; chips now use hashed field
definitions (previous pass).

### Forty-second pass — stop per-frame scans

Lag had two algorithmic causes. Every chip looked up its definition with a
linear scan over the workspace's fields — 300+ of them in this account — and the
list, board and drawer do that for every visible chip on every frame; definitions
are now indexed by gid and by name. The board also rendered every card of every
column eagerly (hundreds for a large project); a column now renders at most 60
cards and shows `+N more`.

### Forty-first pass — truncate instead of failing, collapse the tail

The bounded paginator returned `Malformed: pagination exceeded 10 pages` when
more pages remained, so every refresh of a large project failed outright (the log
shows `could not refresh the view` after the cap). It now stops and returns the
rows it has, logging the truncation; the cap is five pages (500 rows) and the
inbox stays at one.

The sidebar lists the six most recent projects (already ordered by
`modified_at`) and folds the rest behind a **More projects (N)** row that expands
to the full list and back, so a workspace with hundreds of projects cannot bury
the ones in use.

### Fortieth pass — recent-first projects, bounded task lists

Projects now carry their `modified_at` (schema v5 adds the column) and the
sidebar query orders by it descending, nulls last, name as the tie-breaker: the
most recently touched project comes first and the order survives restarts.

Task lists were paginated without limit, so a project with thousands of tasks
queued dozens of 100-row requests (the log shows ~30 pages at ~1.8 s each) and
blocked the sync. `project_tasks` and `user_task_list_tasks` now fetch at most
ten pages (a thousand rows); the inbox stays at one page. The cap is a working
set for the view, not an export.

### Thirty-ninth pass — bounded inbox, cover that can lift

The Inbox fetch walked every page of the notification history: the log shows
back-to-back offset requests after the account switch, all awaited inside
bootstrap's `Init`, which starved the UI for tens of seconds. `get_paginated` now
has a `get_paginated_max` sibling and notifications take **one page** (the newest
100); a poll can no longer walk hundreds of items.

The cover also never lifted after the switch: the new account had no container
(we deliberately do not silently pick a project), so `refresh_container` never
ran and no `SyncStateChanged { syncing: false }` was emitted. Bootstrap now emits
that terminal state when there is no container, revealing the workspace so a
project can be chosen.

### Thirty-eighth pass — a switched account gets its own workspace

After switching accounts the old workspace gid stayed in `last_workspace_gid`, so
every request went to a workspace the new token cannot see and returned 403 in a
loop. Switching now resets `current_account` before bootstrap (so the cache is
cleared as for a new account), and bootstrap validates the stored workspace
against `GET /workspaces`: an inaccessible one is replaced by the first the
account can see, and a project container that is not in that workspace falls back
to its first project. A fresh start with no container still stays on no container.

### Thirty-seventh pass — no PAT flash, chips survive the field refresh

The window rendered the PAT gate whenever `authenticated` was false, which is also
true for the first frames of a signed-in start before `AuthSucceeded` arrives. A
new `auth_checked` flag keeps the cover up until the core reports an auth outcome,
so the gate only appears when it is the real answer.

List chips vanished after the first view because `refresh_people` (the deferred
workspace field fetch) *replaced* `custom_fields` with workspace definitions,
dropping the project attribution the strict filter needs; opening a drawer
refetched project settings and brought them back. Workspace definitions are now
merged by gid, updating name/kind/options while keeping each field's project list.

### Thirty-sixth pass — no spurious sign-out, account switcher

A background load returning 401 used to run the sign-out path, which cleared the
stored token and showed the PAT screen at start-up. Background refreshes (projects,
field definitions, polling, comment/task refreshes) now use `note_load_error`, which
only toasts; only an explicit auth check (`me` during bootstrap) may clear the
token.

Settings gained an account switcher: saved accounts are listed with the current
one ticked, plus **Add account**, **Sign out** and **Clear cache**. Account
metadata lives in `app_settings`; each account's token is kept in the OS keyring
under `pat-<gid>` so switching restores it. Signing in as a different account
clears the task cache first, then rebuilds.

### Thirty-fifth pass — fields wait for their project

Before a project's field settings were fetched, a field value with no matching
definition was treated as belonging everywhere, so another project's field briefly
appeared under the open project. Project grouping now requires a known
definition that names the project (workspace-level definitions, which carry no
project list, still apply everywhere); an unattributed field is hidden until its
attribution arrives. The drawer's per-project rows and the list share the same
rule.

### Thirty-fourth pass — faster start, settings and clear cache

Startup: `me` and `workspaces` are fetched together, and the workspace refresh
now only loads projects; people and custom-field definitions moved to a
`refresh_people` pass that runs after the first view is on screen (and after a
workspace switch). The first-sync cover therefore lifts one round-trip earlier.

Settings: a gear in the sidebar footer opens the shared dropdown with **Clear
cache**, which deletes tasks, memberships, stories, sections, notifications and
sync tokens from the cache, emits an empty snapshot and rebuilds from Asana with
a confirmation toast. Auth, workspaces, projects and people stay, so the sidebar
keeps its shape. Tests: the cache wipe and the menu render.

### Thirty-third pass — fewer serial round-trips

Three load paths now fetch independent resources together instead of one after
another:

- workspace bootstrap: users, projects and workspace custom fields in one
  `tokio::join!` (three round-trips become one);
- container refresh: sections and tasks together (two become one);
- opening a task: the task, its subtasks and its stories together (was task then
  subtasks then stories, three serial calls before the drawer could fill).

Remaining serial work: a task's per-project field settings and sections still go
out one project at a time after the detail is on screen.

### Thirty-second pass — publish the detail before project discovery

Opening a task in two projects felt slow even though its description is part of
the first task call: `TaskDetailLoaded` was emitted only after the per-project
`custom_field_settings` calls, the per-project `sections` calls, the subtasks and
the stories — seven serial requests for two projects. The detail is now emitted
right after the task and its (parallel) subtasks/stories, and the project field
and section discovery happens afterwards, with the drawer's skeletons covering
those regions until it lands.

### Thirty-first pass — a loading cover until the first sync

After sign-in the window now shows a full-window cover (mark, "Syncing your
workspace", a static progress bar) instead of the shell with empty panes. It stays
until the first refresh attempt ends — `SyncStateChanged { syncing: false }` — so
a failed first sync still reveals the UI with its toast rather than trapping the
user. Signing out and back in raises the cover again. Test: the flag is false
after sign-in and true after the sync end.

### Thirtieth pass — skeletons end with the load

The drawer's `pending_detail` marker was *set* when a detail event arrived
instead of cleared, so `loading` stayed true forever: the description always
showed skeleton lines and empty subtasks/comments always showed placeholder rows.
The event now clears the marker, and a test asserts the flag flips false when the
detail lands.

### Twenty-ninth pass — drawer skeletons

While a cached task is on screen and its network refresh is in flight, the drawer
now fills each still-loading region with grey placeholders: three lines for the
description, two rows for custom fields (only when none are cached), a small block
for a project's section until `ProjectSectionsLoaded` arrives, two rows for
subtasks and two for comments. The board's cold start shows three skeleton columns
instead of "No sections yet". Content that is already cached (title, chips, dates)
still renders immediately; skeletons only mark what is genuinely outstanding.

### Twenty-eighth pass — visible fetching

Loading was only a dimmed pane and a spinner on the Refresh button. Now:

- a **Syncing** badge sits in the view header while a sync runs, and the footer's
  "Syncing..." is warning-coloured and semibold (the Refresh button keeps its
  spinner);
- an empty list during the first sync shows six skeleton rows instead of "No
  tasks yet";
- the drawer shows a **Saving** badge in its header while the open task has a
  write in flight, and a pending row is dimmed — the same state that already
  blocks further field edits.

### Twenty-seventh pass — sync on open, lighter view load

The sync loop used to wait one jittered interval (up to 60 s) before its first
tick, and a bootstrap or container switch left the view due until the next one.
The loop now starts due and re-arms to "now" after any command that leaves the
view due, so opening the app (or switching project) syncs immediately; later ticks
keep their jitter. View loading also stopped reading `custom_field_settings` for
every project a task belongs to: only the open project's settings load with the
view (they are what label its chips), and a task's other projects are read when
its drawer opens.

### Twenty-sixth pass — the label follows the move

The move succeeded but the drawer's section label kept the old name for a
non-active project: the label reads `project_sections`, and only the active
container's detail was refreshed. Applying a section choice now updates that
project's `current_section_gid` in place (for the active project too), so the
dropdown reflects the move as soon as it happens.

### Twenty-fifth pass — sections of every project

The Projects block showed `-` for a project that was not open, and the move
handler sent the *active* project with the other project's section. Loading a
task detail now fetches the sections of every project it belongs to and emits
`ProjectSectionsLoaded`; each project's section is a dropdown backed by that list,
and the move targets the project it belongs to. Test: a second project's menu
renders its sections.

### Twenty-fourth pass — a timed click window

The one-shot `suppress_row_click` fixed the fall-through but could swallow the
next genuine click if a menu action's click never reached the row, which read as
"click a task and nothing happens". It is now a 250 ms window (`Instant`), set
whenever a menu applies or a backdrop dismisses; the row and card ignore clicks
inside it and the chip triggers refuse to reopen the menu inside it. Menu rows
also apply on mouse-down, so the overlay handles the press before anything under
it, fixing the dropdown that jumped and lost the option.

### Twenty-third pass — menu clicks stop at the menu

Choosing a section from the move menu also opened the drawer: the menu closed on
the click, so the row's handler no longer saw an open menu and treated the same
click as a row click. Applying any menu action now sets a one-shot
`suppress_row_click`, which the row and card handlers consume before opening the
drawer.

### Twenty-second pass — no rubberbanding on field edits

A field chip could flip new → old → new: a task fetch that raced a pending
write cleared `sync_pending` and overwrote the optimistic `fields` column. The
upsert now keeps `sync_pending` and the local fields while a write is in flight,
settle clears pending *before* writing the server copy, and chips ignore clicks
until the open task is no longer pending (a menu action is also refused then).
Test: a stale fetch leaves the optimistic value and the pending flag intact.

### Twenty-first pass — true field attribution

A field from a second project still appeared under the first one: attribution only
existed for the active project's settings, so any other field was treated as
workspace-wide. Loading a task detail now reads `custom_field_settings` for every
project the task belongs to, so each definition knows all of its projects and the
list, board and drawer hide it where it is not declared. Clicking a project's name
collapses its group, like the chevron.

### Twentieth pass — unique ids and project-scoped chips

Opening the drawer panicked in debug builds with "Duplicate a11y node id": the
same chip id was rendered both in a row and in the drawer, and a field declared by
two projects appeared twice inside the drawer. Every interactive element now
carries a surface scope (row/card/drawer/project) in its id, including the menu
triggers and due chips. List and board also filter chips to the fields the viewed
project declares; the drawer still groups every project's fields.

### Nineteenth pass — projects group their fields

The drawer's single Section row became a **Projects** block: one collapsible group
per project, a section control beside each name, and that project's custom fields
under it, still edited through the shared dropdown. Definitions now record which
project declared them, so the grouping is real rather than every field repeated.
Caveat: other projects' section names are not fetched (their rows show "-"), and
project attribution exists only for projects whose settings have been read. Test:
the group collapses and expands.

### Eighteenth pass — header cleanup and copy link

The header's "Task details" text is gone: the completion button leads the row, and
a copy-link button sits beside Close. Copying writes
`https://app.asana.com/0/0/{task_gid}/f` to the clipboard and confirms with a
toast. Test: the clipboard entry holds that URL.

### Seventeenth pass — completion in the header

The drawer's completion row was a checkbox under the title. It is now a compact
button in the header next to Close ("Mark complete" / "Completed"), matching the
web drawer's top bar; the body row and its checkbox are gone, and the button sends
the same `ToggleTaskComplete` command.

### Sixteenth pass — the due selector is a calendar again

Replacing the inline picker with a quick menu removed arbitrary dates. The drawer's
due row is the calendar picker again (its trigger shows the date, clicking opens
the calendar), and a caret beside it still opens the quick menu, so both are one
click away. open_task rebuilds the picker per task; closing the drawer drops it.

### Fifteenth pass — one dropdown for sections, dates and people

The move button jumped to the next section; it now opens a section list with the
current one checked, matching the web. Due and assignee got the same treatment in
the list, the board and the drawer, so the drawer's assignee and section Selects
were replaced by menu rows and the per-picker entities, preselect passes and the
inline date picker were removed with them. Due quick choices are Today, Tomorrow,
Next week and Clear; arbitrary dates need a date item in the menu, which is the
remaining gap. Tests: the section menu opens and renders.

### Fourteenth pass — the dropdown really floats

With definitions confirmed (workspace 2, project merged 4), clicking a chip
opened the menu but the app grew an empty band at the bottom: the backdrop and
panel were absolute children of the root flex, so they were laid out in flow
rather than overlaid. Both now render through `deferred(anchored().position(..))`,
which draws above every pane; the panel no longer contributes height and the
layout stays put. This is also the layer gpui-component's own menus use.

### Thirteenth pass — project-local field definitions

The user's log showed the workspace custom-field call succeeding, yet no chip was
editable: Asana lists project-local fields only on the project. The core now also
reads `GET /projects/{gid}/custom_field_settings`, merges those definitions with
the workspace's by field gid, caches the union and logs the count, so a missing
definition is a log line instead of a silent dead chip. Trim grew to 42 paths.
Test: the project settings parse.

### Twelfth pass — one field dropdown, a real drawer scroll

The per-field Selects never appeared in practice: rows cached before field gids
existed matched no definition, so the drawer showed read-only chips. Custom
fields now share one dropdown, opened by clicking any chip in the drawer, the
list or the board, anchored at the click with a backdrop that closes it; the
match falls back to the field name and the optimistic write does the same, so a
gid-less row updates instead of duplicating. The drawer's scroll box is
absolutely sized inside the clipped pane, because a percentage-height flex child
grew with its content and never scrolled. A row click that opened the dropdown
no longer also opens the drawer. Test: the dropdown renders with options.

### Eleventh pass — density, movement, scrolling

Future due dates are normal text instead of warning yellow. Rows and cards show
four custom-field chips and a "+N" for the rest, keeping the due chip and the
assignee in view. A move button on every row sends the task to the next section,
wrapping. Board chips with enum options cycle on click, sending the same
`SetCustomField` path as the drawer. The drawer became a clipped pane with an
inner scroll container, so long details no longer paint over the status footer.
Tests: the chip cycle and the move target.

### Tenth pass — due-date wording, editable fields

Due dates now speak Asana: Yesterday (red), Today (yellow), Tomorrow (green),
otherwise the short date, with past dates red; the drawer, list and card share
one helper. Custom fields are editable when the workspace exposes enum options:
the drawer builds one picker per enum field from
`GET /workspaces/{gid}/custom_fields`, preselects the current value, and a choice
sends `SetCustomField`, which rewrites the cached field list optimistically,
enqueues a `RestoreFields` inverse and `PUT`s the field gid. Definitions are
cached per workspace in settings. Tests: definitions and patch bodies at the
transport, the engine round trip.

### Ninth pass — date picker, drawer fields

The due row used to be a label plus a Set button that opened a DatePicker, which
rendered its own "Select date" trigger — two controls to change one field. The
picker is now the row's control: created once per opened task, seeded by its own
state, minimal appearance, placeholder showing the current date, clicking it opens
the calendar, and a cleared value sends `DueUpdate::Clear`.

`TaskDetail` carries the same custom-field values as the list row, read from the
same column, and the drawer renders them as a name column plus the tinted chip
(up to six). Tests: the detail round trip and a drawer render with fields.

### Eighth pass — Inbox rows, error honesty, overflow

Activity rows now follow the web Inbox: read circle, bold work-object title, actor
with avatar and action, story text, and day rules; clicking the circle toggles
read and unread through the two mark endpoints. A failed load keeps its reason on
`InboxLoaded`, which the pane shows in a banner with Retry instead of claiming
the user is caught up, and a non-scope failure is no longer toast-only. Board chip
rows wrap and every chip is capped, so a card cannot overflow its column; the list
row clips instead. Tests: the error banner, the read/unread toggle in both
directions.

A user report showed both lines of a row reading "Marco sent an update": those
notifications carry no work object and no story text, so the title and the meta
action were the same fallback. The title now falls back to the humanised subtype
and the meta drops the action when there is no work object, and unknown subtypes
are humanised from the raw value. Unit tests cover the no-subject case, an
unknown subtype, a work-object title and a story text equal to the title. The core
also logs the loaded count and first subtype at debug level, which is what makes
"which events is this workspace sending" answerable from the log.

### Seventh pass — custom fields and colour

The list was missing the fields Asana puts on every row. The API now models
`CustomField` values, both task presets request the enum name and colour, schema
v4 stores a small JSON column of displayable values (empty ones dropped), and the
row and card render up to two tinted chips. Avatars take a stable colour from a
hash of the name, and Asana's annotation colour names map onto the palette in
`theme::annotation`. Tests: the preset strings, the cache round trip and empty
value handling, and a render pass of both views.

### Sixth pass — theme, separators, cursors

The shell now ships Catppuccin Macchiato (`theme.rs`), applied over the component
layer's dark theme: base/mantle/crust surfaces, text and subtext foregrounds,
surface hairlines for list separators, blue as the interactive accent with
sapphire and lavender for hover and active states, and the semantic red, yellow,
green and sky for danger, warning, success and info. Row and section-header
hairlines use that border token. Clickable components (buttons, checkboxes,
sidebar rows) are routed through helpers that add the hand cursor, and rows,
cards, palette hits and Inbox rows call it directly: the library defaults to the
arrow. Test: `the_theme_is_catppuccin_macchiato`.

### Fifth pass — drawer switching

Selecting a task used to clear the payload, which unmounted the drawer and
released its width until the next detail arrived: the pane closed and reopened on
every switch. The drawer is now mounted from the moment a task is selected and
renders a skeleton (header, title, property rows, description blocks) until the
payload lands, so the width and chrome stay put. Test:
`switching_tasks_keeps_the_drawer_open_with_a_skeleton`.

The second half of the same bug was in the outside-press handler: the body pane
closes the drawer on mouse-down, so pressing another row dismissed the pane
before the row's click could switch to it. Rows and cards now claim the press,
and the pane consumes the claim before deciding to close. Test:
`a_press_on_a_task_does_not_close_the_drawer`. (Simulated mouse events do not
reach this test harness — a click on the sidebar has no effect either — so the
claim is exercised through the same function the pane calls.)

The same rule was missing for the header: pressing Refresh, Search or the view
toggle dismissed the drawer before the click landed, so the control appeared dead.
The header now claims the press too. While there, the List and Board buttons
became one toggle whose icon and tooltip name the mode it switches to. Tests:
`the_view_toggle_flips_between_list_and_board`, plus the existing press test.

### Fourth pass — the Inbox

Bound the pane to the API that the correction below uncovered. `asana-api` gains
`notifications` and `mark_notifications` with their models; schema v3 adds the
`notifications` table; the protocol gains `RefreshInbox`,
`MarkNotificationsRead`, `MarkAllNotificationsRead` and `InboxLoaded`; the engine
loads the Inbox after bootstrap and on each poll, emits the cache with the
snapshot so the badge survives a restart, marks read optimistically with rollback
on `failed_gids`, and stops retrying a token that lacks the scope. The shell
splits the pane into Activity (server) and System (local), replaces Archive with
Read, drops the archive machinery, and marks a row read on click.

Tests: the transport page shape and both mark endpoints, the cache round trip
and read state, bootstrap loading the Inbox, mark-one and mark-all, and both
shell sides.

### Fourth pass — the Notifications API

The re-audit claimed Asana exposes no Inbox endpoint. That was wrong: the
vendored OAS declares a Notifications API (`GET /users/{gid}/notifications` with
`notifications:read`, plus `markRead`/`markUnread` with
`notifications:write`), and Asana's public reference documents it. The claim came
from memory rather than from the document, which is the failure mode this repo's
documentation rules exist to prevent. SPEC4, the README and this file are
corrected, the three operations are in `KEEP_OPERATIONS`, and binding the Inbox
to the API is listed as the next feature.

### Third pass — batch 4: bloat and documentation

The `pending_mutations` table is gone from the schema and the fixture; the
test-only `async-channel` dependency moved to `[dev-dependencies]`; 18 citations
of the deleted SPEC3 became SPEC4 across 13 files; the README's two broken code
spans, the SPEC4 benchmark span and its retry count, the `Cargo.toml` pin note
and the `rust-toolchain.toml` cross-reference are corrected; SPEC4 §4.1 lists
the new settings key, §4.5 the empty-poll rule, §5.2 the keyboard behaviour and
the shared due label, and §6 the current 65-test suite.

### First pass — batch 1 (`81958ef`): correctness and dead code

| Audit item | Fix |
|------------|-----|
| P0 section drop | `Db::task_item(gid, container_hint)` left-joins the membership, so `TaskUpdated` keeps `section_gid`/`position`. |
| P1 syncing leak | `refresh_container` folds a sections failure into the single result, so `syncing: false` is always emitted. |
| P1 stale drawer | The engine records `selected_task`; `emit_task_updated` attaches a fresh `TaskDetail` for it. |
| P2-1 pagination | `next_page.path` is used verbatim; a path lacking `offset=` is repaired once. |
| P2-2 zombie drawer | `pending_detail` records the requested gid; anything else is dropped. |
| P2-3/4 status strip | Panes are a row inside a `v_flex`; only warning and error text lingers in the footer. |
| P2-5 story events | `classify` maps story events onto their task; `poll_once` refetches that feed. |
| P2-6/7 palette index, temp id | Maintained incrementally; the temp gid re-keys the selection, drawer, subtasks and palette (the feed followed in the third pass). |
| P2-8 comment feed | `Db::stories` keeps only `''`/`comment`/`comment_added`. |
| P2-9 no-op writes | Unchanged title closes the editor without a PUT. |
| Dead code | `ApiError::is_retryable`, `AuthError::Encoding`, `asana_core::VERSION`, `timeutil::is_overdue`, the pending-mutation helpers and `EchoRegistry::len`/`is_empty` removed. |
| Test mock | The rollback test mocks `PUT`. |

### First pass — batch 2 (`d473679`): polling, crash honesty, window, shutdown

`InverseOp::RestoreTask` carries the notes columns; `search::rank` is generic
over `AsRef<str>`; refocus polls only after the interval; the loop uses a
re-armed jittered deadline; schema v2 adds `idx_tasks_sync_pending`; selecting a
project persists the workspace; an older `view_id` is dropped; the window is
1280x800 with a 900x600 minimum and the title "Asana"; the shell sends
`Shutdown` and `main` joins the core so the WAL is checkpointed.

---

## Suggested order for what is left

1. `rebuild_rows`: stop cloning every task per event (the last real perf item at
   the 10k scale).
2. A plain task-create test and a `move_task` test (success, failure, My Tasks
   refusal), so the remaining write paths are covered like the rest.
3. Split `app.rs` into list/board/drawer/inbox/palette modules.
4. Add the Milestone 5 release job, then let CI prove the Linux build and the
   OAS trim.
5. Delete the gitignored bench leftovers.
