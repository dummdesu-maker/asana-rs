# Project Specification: `asana-rs` (Native Rust Asana Client with GPUI)

**Version:** SPEC4. The corrections that produced this document are listed in
section 8.

**Basis for this document.** Every quantitative claim here was measured or
verified against something real: the code at `d08a214`, the pinned dependency
versions in `Cargo.lock`, the vendored Asana OAS (commit
`466e40b476c01ed5e50543a5616bc83d136aba14`, SHA-256
`48609ae9b7e203fc352cc47f72ac8804aba491ddf1409ec873480f2278ae6131`), and the
startup and memory runs recorded in the README. Where a requirement is not met
today it is labelled **[REQ]**, where it is implemented it is labelled **[BUILT]**,
and where it is deliberately postponed it is labelled **[DEFERRED]**. Nothing
here claims a measurement that was not taken.

---

## 1. Objective and non-negotiables

Build a fast, lightweight, native desktop Asana client in Rust with **GPUI**
through **gpui-kit**, **SQLite** through **rusqlite**, and **Tokio + reqwest**.
No Electron, no WebView, no Node runtime.

### 1.1 Performance and resource budget (revised to measured reality)

Reference machine: Windows, GNU toolchain, integrated AMD Radeon GPU,
`gpui-kit 0.11.0` over `gpui-pre 0.3.14`, `bench-ui` profile.

| Metric | Measured | Budget |
|--------|----------|--------|
| `main()` to first painted cached row | 589.3 ms | **[REQ]** at most 800 ms |
| Window visible to first painted row | 18 ms | **[REQ]** at most 50 ms |
| Platform cost (init, window, DirectX 11 device) | about 546 ms | informational |
| RSS after rendering | 65.1 MiB | **[REQ]** at most 80 MiB |

The previous "< 100 ms from `main()`" target is not achievable with this GPU
stack on this machine: 546 ms of the 589 ms is GPUI/Windows platform work
(127 ms platform init, 419 ms window and DirectX device creation). It is replaced
by the two-part budget above, which separates platform cost from the part this
application controls.

Benchmark procedure (**[REQ]**):

- `--bench-startup --db-path <file>` opens the supplied database, loads the
  cache, and exits with code 0 at the first frame that paints cached rows.
- First paint must come from the cache. The network bootstrap may run
  concurrently but must never delay the first painted row.
- The run prints elapsed milliseconds and process RSS. The bench needs a visible
  window; a hidden or minimised window suppresses paint callbacks.
- The measured fixture holds 10,000 tasks; the active project shows 836 of them,
  so both numbers are reported.

### 1.2 Hard guardrails

1. **Single GPUI dependency.** Pin `gpui-kit = "=0.11.0"` with features
   `component` and `assets`. Do not depend on `gpui` or `gpui-component`
   directly. Dev-dependencies add `test-support` for `#[gpui_kit::test]`.
2. **Do not invent APIs.** Read the pinned crate sources under
   `$CARGO_HOME/registry/src` before using a widget. The upstream docs site is
   optional; it is a network dependency and must not be required to build.
3. **Thread and I/O separation.** All SQLite and HTTP work happens on the single
   core thread; the UI observes `CoreEvent` values only.
4. **Stable `ElementId`s.** IDs derive from Asana gids, never vector indices.
   Labels created inside helpers or loops carry explicit content-derived ids,
   because `Label::new` defaults its id to the call site and repeated helpers
   otherwise collide in the accessibility tree.
5. **PAT hygiene.** The token lives in a `SecretString` whose `Debug` and
   `Display` are redacted. The `ASANA_PAT` environment fallback is gated
   behind `cfg(debug_assertions)`.
6. **Crash consistency.** Every optimistic mutation persists `sync_pending`
   before the network call; `tasks.raw_json` holds the last authoritative
   payload; `Init` restores pending rows from it. The next successful poll
   reconciles anything the restore could not know.
7. **Write envelope.** Every write body is `{"data": {...}}`.
8. **Gates.** `cargo fmt-check`, `cargo lint` and `cargo test-all --locked`
   (nextest) pass before any commit that claims a milestone; `cargo test
   --workspace` is the fallback where nextest is unavailable.

---

## 2. Toolchain, pins and workspace

### 2.1 Toolchain

- `rust-toolchain.toml` pins the **stable channel**; the verified toolchain for
  this tree is rustc and cargo 1.99.1, recorded in the README.
- Root `Cargo.toml`: edition 2024, `resolver = "3"`, a committed
  `Cargo.lock`.
- `[profile.bench-ui]` inherits release with debug assertions on, because a
  true release build of the GPUI stack needs the Windows SDK HLSL compiler
  (`fxc.exe`), which the reference machine lacks. Release builds belong on
  `windows-latest` CI.

### 2.2 Resolved dependencies

| Crate | Resolved | Note |
|-------|----------|------|
| `gpui-kit` | 0.11.0 | pinned exactly; brings `gpui-pre 0.3.14` |
| `reqwest` | 0.12.28 | `json` plus `rustls-tls`, no default features |
| `rusqlite` | 0.43.0 | `bundled` |
| `keyring` | 3.6.3 | default features off; apple-native, windows-native, sync-secret-service, crypto-rust |
| `htmd` | 0.6.1 | HTML to Markdown, used in core only |
| `directories` | 6.0.0 | cache path fallback chain |
| `chrono` | 0.4.45 | local dates and the 23.5 h token pre-check |
| `uuid` | 1.29.3 | temp ids for optimistic creates |
| `sysinfo` | 0.31.4 | **normal dependency** of `asana-app`: the RSS bench lives in `src`, so it cannot be a dev-dependency |
| `tokio` | 1.54.1 | core runtime and mpsc command channel |
| `wiremock` | 0.6.5 | dev only |

There is **no** `nucleo-matcher` dependency: the palette ranks with a small
local scorer in `crates/asana-app/src/search.rs` (see 5.2).

---

## 3. `crates/asana-api`

### 3.1 Vendored OAS and typed models

- The upstream document is vendored at a pinned commit with its SHA-256 and
  licence recorded in `specs/SOURCE.md`. The upstream licence is **MIT**.
- `scripts/trim_oas.py` deterministically subsets the document: two runs are
  byte-identical, and the trimmed copy has **42 paths and 113 components**
  (86 schemas, 19 parameters, 6 responses, 2 security schemes), 14 tags and about
  881 KB. Selection is per operation. The list is a development superset: the
  operations the client calls today plus the ones its next features are expected
  to need, so a codegen run already covers project detail, section editing, task
  delete and duplicate, followers, dependencies, tags, favourites, comment
  editing, project members, task counts, server typeahead, the Notifications API
  and the two custom-field definition lists (workspace and project) the drawer
  edits with. It also keeps the
  security schemes the operations require and the tag definitions they are filed
  under, because a `$ref`-only closure drops both.
- The trimmer refuses to write a document whose references do not resolve, whose
  security requirements name a missing scheme, or whose operation tags are
  undeclared. CI runs it twice and compares the output.
- Facts established by exercising the document:
  - it does **not** declare `GET /users/me` (runtime-only; the client
    implements it by hand);
  - upstream status codes are unquoted integers, so the trimmer normalises every
    `responses` key to a string;
  - `GET /users/{user_gid}/favorites` exists, but favourites remain out of
    scope because they are a mixed resource list needing its own table;
  - compact response schemas do not declare `opt_fields` additions: the project
    list is typed as `ProjectCompact`, so the client passes `archived=false` to
    the endpoint instead of trusting the response field, and the workspace list
    stores `is_organization` even though `WorkspaceCompact` omits it;
  - `TaskBase.memberships` is marked `readOnly` while its description calls it
    create-only, so the client sends it on create only for section placement and
    always with a real project gid;
  - `/projects/{project_gid}` is deliberately not kept: nothing reads, updates
    or deletes a single project, and the path carries a `DELETE`.
- Typed request and response models are **hand-written** for the endpoints the
  client consumes. Code generation from the trimmed OAS is **[DEFERRED]**; the
  vendored document and trimmer are ready for it and the client API would not
  change.
- No `build.rs` fetches anything at build time.

### 3.2 Error model

~~~rust
pub enum ApiError {
    Unauthorized,
    Forbidden { message: String },
    NotFound { message: String },
    InvalidRequest { message: String },
    RateLimited { retry_after: Duration },
    Sync(SyncError),
    Malformed { message: String },
    Asana { status: u16, errors: Vec<AsanaErrorDetail> },
    Transport(reqwest::Error),
}

pub struct AsanaErrorDetail { pub message: String, pub help: Option<String>, pub phrase: Option<String> }
pub enum SyncError { TokenExpired { fresh_token: String } }
~~~

- Parse `{"errors":[{"message","help","phrase"}]}` on every non-2xx response.
- Only **401** clears credentials. **403** is a per-resource denial and must never
  log the user out.

### 3.3 The 412 sync-token contract

Asana answers **412** both to the initial `/events?resource={gid}` call (no
`sync` parameter) and to an invalid or expired token. Both bodies carry a
top-level `sync` token.

~~~rust
pub struct EventsPage { pub events: Vec<Event>, pub sync: String, pub has_more: bool }
pub async fn get_events(&self, resource_gid: &str, sync_token: Option<&str>) -> Result<EventsPage, ApiError>;
~~~

- A 412 maps to `ApiError::Sync(SyncError::TokenExpired { fresh_token })`.
  There is no separate "initial sync" variant; the caller stores the token and
  calls again.
- A 412 without a `sync` field is `ApiError::Malformed` and forces a full
  recrawl.
- `resource` must be a task, project or goal, never a user task list.
- One token covers a bounded number of events; when `has_more` is true the
  caller must call again with the returned token. The client drains pages and does
  not assume a specific page size.

### 3.4 Rate limiting and retries

- Global semaphore: 4 concurrent requests.
- Global token bucket: 100 requests/minute with burst 10. This budget keeps a wide
  safety margin below Asana's documented ceiling.
- On **429**, honour `Retry-After` and retry with per-attempt exponential
  backoff: three retries, so at most four requests, then
  `ApiError::RateLimited`. The wait is pinned by `a_429_waits_out_retry_after`,
  which asserts the elapsed time rather than just the retry count. Jitter is
  recommended but not required; the current client does not add it.
- **Method-aware retry:** 429 is retryable for every method (the request was not
  processed). 5xx and transport timeouts are retryable **only** for idempotent
  methods: `GET`, `PUT`, `DELETE`. A `POST` is never retried on 5xx or a
  timeout, so a task creation cannot duplicate.
- **Asana has no `PATCH /tasks/{task_gid}` route** (it answers 404 "No matching
  route for request"). Task updates use **`PUT`**. This is pinned by
  `updating_a_task_uses_put_and_only_sends_changed_fields`.

### 3.5 Envelopes, pagination and `opt_fields`

- Unwrap `{ "data": T, "next_page": ... }` and page with `limit=100`.
- Prefer `next_page.path` **verbatim**: the OAS says it already contains the
  query parameters (`?limit=...&offset=...`). Append `offset` only when the
  returned path lacks it, so a parameter is never sent twice.
- Hard cap: 100 pages, then `ApiError::Malformed`.
- Presets are exact strings; do not add fields without a column to store them:

~~~text
TASK_LIST_FIELDS   = "gid,name,completed,due_on,due_at,assignee.gid,assignee.name,memberships.project.gid,memberships.section.gid,memberships.section.name,num_subtasks,modified_at,custom_fields.gid,custom_fields.name,custom_fields.type,custom_fields.display_value,custom_fields.enum_value.gid,custom_fields.enum_value.name,custom_fields.enum_value.color,custom_fields.multi_enum_values.gid,custom_fields.multi_enum_values.name,custom_fields.multi_enum_values.color"
TASK_DETAIL_FIELDS = "gid,name,completed,notes,html_notes,due_on,due_at,assignee.gid,assignee.name,projects.gid,projects.name,memberships.project.gid,memberships.section.gid,memberships.section.name,parent.gid,parent.name,num_subtasks,modified_at,custom_fields.gid,custom_fields.name,custom_fields.type,custom_fields.display_value,custom_fields.enum_value.gid,custom_fields.enum_value.name,custom_fields.enum_value.color,custom_fields.multi_enum_values.gid,custom_fields.multi_enum_values.name,custom_fields.multi_enum_values.color"
~~~

- **Tags are out of scope in v1** and deliberately absent from the presets.

### 3.6 Section moves

~~~rust
pub async fn move_task_to_section(
    &self,
    task_gid: &str,
    container: ContainerKind,       // Project or UserTaskList
    container_gid: &str,
    target_project_gid: &str,
    target_section_gid: &str,
) -> Result<(), ApiError>;
~~~

- `ContainerKind` makes it impossible to pass a user task list where sections
  are required; the call returns `ApiError::InvalidRequest` instead.
- When the task is already in the project: `POST /sections/{sid}/addTask` with
  `{"data":{"task": gid}}`.
- When it is not: `POST /tasks/{gid}/addProject` with
  `{"data":{"project": pid, "section": sid}}`. This branch is implemented and
  unit-tested but not reachable from the shell yet, because the app can only move
  tasks inside the current project (**[DEFERRED]**: cross-project move UI).

---

## 4. `crates/asana-core`

### 4.1 SQLite schema (v5)

- One connection owned by the core thread.
- Pragmas: `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=5000`,
  `foreign_keys=ON`.
- Schema version through `PRAGMA user_version`; v1 creates the tables below, v2
  adds the partial index on pending rows, v3 adds the Inbox mirror of the
  Notifications API, v4 adds the custom-field column the list renders, and v5
  adds project recency through `projects.modified_at`.

~~~sql
app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)
    -- last_workspace_gid, active_container_gid, active_container_kind
    -- (project|user_task_list), view_mode (list|board), user_task_list:workspace_gid,
    -- custom_fields:workspace_gid (the field definitions, as JSON)

workspaces (gid TEXT PRIMARY KEY, name TEXT NOT NULL, is_organization INTEGER NOT NULL)
users (gid TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT)
workspace_users (workspace_gid TEXT NOT NULL, user_gid TEXT NOT NULL,
                 PRIMARY KEY (workspace_gid, user_gid))
projects (gid TEXT PRIMARY KEY, workspace_gid TEXT NOT NULL, name TEXT NOT NULL,
          color TEXT, archived INTEGER NOT NULL DEFAULT 0, modified_at TEXT)
sections (gid TEXT PRIMARY KEY, container_gid TEXT NOT NULL, name TEXT NOT NULL,
          position INTEGER NOT NULL)
tasks (gid TEXT PRIMARY KEY, parent_gid TEXT, name TEXT NOT NULL, completed INTEGER NOT NULL,
       due_on TEXT, due_at TEXT, assignee_gid TEXT, assignee_name TEXT, notes TEXT,
       html_notes TEXT, notes_md TEXT, num_subtasks INTEGER NOT NULL DEFAULT 0,
       modified_at TEXT, sync_pending INTEGER NOT NULL DEFAULT 0, raw_json TEXT,
       fields TEXT)
task_memberships (task_gid TEXT NOT NULL, container_gid TEXT NOT NULL, section_gid TEXT,
                  position INTEGER NOT NULL DEFAULT 0,
                  PRIMARY KEY (task_gid, container_gid))
stories (gid TEXT PRIMARY KEY, task_gid TEXT NOT NULL, created_by_name TEXT, text TEXT,
         html_text TEXT, text_md TEXT, resource_subtype TEXT, created_at TEXT)
sync_tokens (resource_gid TEXT PRIMARY KEY, token TEXT NOT NULL, updated_at INTEGER NOT NULL)
notifications (gid TEXT PRIMARY KEY, workspace_gid TEXT NOT NULL, created_at TEXT,
               is_read INTEGER NOT NULL DEFAULT 0, actor_name TEXT, subtype TEXT,
               subject_gid TEXT, subject_kind TEXT, subject_name TEXT, story_text TEXT,
               raw_json TEXT)
~~~

Indexes:

~~~sql
CREATE INDEX idx_projects_workspace        ON projects(workspace_gid, archived);
CREATE INDEX idx_sections_container_pos    ON sections(container_gid, position);
CREATE INDEX idx_memberships_container_pos ON task_memberships(container_gid, section_gid, position);
CREATE INDEX idx_tasks_parent              ON tasks(parent_gid);
CREATE INDEX idx_tasks_assignee_completed  ON tasks(assignee_gid, completed);
CREATE INDEX idx_stories_task_created      ON stories(task_gid, created_at);
CREATE INDEX idx_tasks_sync_pending        ON tasks(sync_pending) WHERE sync_pending = 1;
CREATE INDEX idx_notifications_workspace_created
                                           ON notifications(workspace_gid, created_at DESC);
~~~

### 4.2 Credentials

~~~rust
pub trait TokenStore: Send + Sync {
    fn get_pat(&self) -> Result<Option<SecretString>, AuthError>;
    fn set_pat(&self, token: &SecretString) -> Result<(), AuthError>;
    fn clear_pat(&self) -> Result<(), AuthError>;
}
~~~

`KeyringTokenStore` uses the OS keychain (service `asana-rs`, user `pat`);
`MemoryTokenStore` keeps every test off DBus, Keychain and the Windows
Credential Manager.

### 4.3 Commands, events and payloads

The protocol lives in `protocol.rs` and is the only seam between the UI and the
core. It contains the full command and event set shipped today:

`CoreCommand`: `Init`, `SavePat`, `SelectWorkspace`, `SelectProject`,
`SelectMyTasks`, `SelectTask`, `RefreshView`, `SetWindowFocused`,
`ToggleTaskComplete`, `CreateTask`, `UpdateTask`, `MoveTaskToSection`,
`AddComment`, `RefreshInbox`, `MarkNotificationsRead`,
`MarkNotificationsUnread`, `MarkAllNotificationsRead`, `SetCustomField`,
`SaveViewMode`, `Shutdown`.

`CoreEvent`: `AuthRequired`, `AuthSucceeded`, `SnapshotLoaded`,
`WorkspaceDataUpdated`, `ViewTasksLoaded`, `TaskDetailLoaded`,
`TaskUpdated`, `TaskCreated`, `TempIdReplaced`, `TaskDeleted`,
`StoryAdded`, `InboxLoaded`, `CustomFieldsLoaded`, `SyncStateChanged`,
`Toast`.

Delivery rules:

- The UI tracks its current view id and drops `ViewTasksLoaded` whose `view_id`
  is older than the current one.
- `TaskDetailLoaded` is applied only when `requested_gid` matches the task the
  drawer asked for; a late response with no matching request is dropped.
- `TempIdReplaced` re-keys the selection, drawer, subtasks and palette index.
- `searchable_tasks` carries every cached task in the active workspace and is
  maintained incrementally on create, update, delete and temp-id replacement.

Field status, stated honestly:

- `DueUpdate::DateTime` exists and is handled by the API client but has no UI
  producer yet (**[DEFERRED]**: due-time editing).
- `SyncStateChanged.progress` is reserved and always `None` until page-level
  progress is implemented.
- `SelectWorkspace` and `SelectMyTasks` are implemented in the core. The shell
  has no workspace switcher and no My Tasks entry (**[DEFERRED]**, section 7).

### 4.4 Optimistic mutation model (as built)

- A mutation first writes the optimistic value to SQLite, captures an
  `InverseOp` snapshot of every field it may change, marks the row
  `sync_pending` and emits the updated payload.
- The core processes commands **sequentially on one thread**. Writes to different
  tasks therefore do not race, but they are serialized: a slow request delays the
  next command and the next poll. The per-task queue is bookkeeping (completion
  and cascade), not a concurrency mechanism. Parallel per-task dispatch is
  **[DEFERRED]**; if it lands, the queue becomes the ordering primitive.
- On success the authoritative server payload is merged, `sync_pending` clears
  and a temp gid is replaced with the server gid.
- On failure the inverse is applied, the rest of that task's queue is dropped,
  pending clears and a toast is emitted. Only 401 clears credentials; 403 toasts.
- Echo suppression records the server `modified_at` per task and drops an event
  refetch whose merge would only repeat our own write. Stamps are cleared when a
  poll for their container completes.
- Crash recovery restores pending rows from `raw_json` and clears the flag. It
  does **not** force a refetch; the next successful poll reconciles any state the
  restore could not know.

### 4.5 Delta sync

- One watcher for the selected container. Projects are watched with
  `resource={project_gid}` on `/events`.
- User task lists are not event-capable. The core keeps a periodic re-fetch
  fallback, but the shell no longer offers that view (**[DEFERRED]**, section 7).
- Poll every 60 s with +/-10% jitter. Pause while the window is unfocused; on
  refocus, poll only if the interval has elapsed. A poll that found no events
  still counts as a completed sync, so a quiet project does not make every
  refocus cost another round-trip.
- Drain `has_more` up to 10 pages per tick so one burst cannot exhaust the
  request budget.
- If the stored token is 23.5 hours old, or Asana rejects it, refresh the token and
  fully recrawl the container.
- Event triage: task, story and section resources are handled. Story events are
  only observable through their task, so they refresh that task's comment feed
  (and the drawer when it is open). `project` resource events are ignored; no
  cached structure depends on them.
- Actions: `deleted` removes the task and its dependants; `removed` drops the
  membership in the watched container; `undeleted` and `added`/`changed`
  refetch.
- Refetch up to 20 changed tasks individually with the detail preset; beyond that,
  or on any section change, recrawl the container.

### 4.6 Time and text rules

- `due_on` (local date) and `due_at` (UTC instant) are mutually exclusive on
  the wire: setting one clears the other, and `DueUpdate::Clear` nulls both.
- Overdue is computed once in core: for `due_at`, an instant before now; for
  `due_on`, a date before the local today; never for completed tasks.
- Asana HTML (`html_notes`, `html_text`) is converted to Markdown in core via
  `htmd` and stored in `notes_md` and `text_md`. System activity stories are
  filtered out of the comment feed.

---

## 5. `crates/asana-app`

### 5.1 Lifecycle

- Window: title "Asana", 1280x800 default, 900x600 minimum. There is no bundled
  icon; `WindowOptions::icon` is an X11-only option (**[DEFERRED]**).
- `gpui_kit::init(cx)` runs before `open_window`.
- Graceful shutdown: the shell sends `CoreCommand::Shutdown` when dropped and
  `main` joins the core thread, so `PRAGMA wal_checkpoint(TRUNCATE)` runs
  before the process exits.
- `--bench-startup` behaves as specified in 1.1.

### 5.2 Shell layout and responsibilities (as built)

**Settings.** A gear in the sidebar footer opens the shared dropdown with
**Clear cache**: it deletes cached tasks, memberships, stories, sections,
notifications and sync tokens, then rebuilds from Asana with a toast. Auth,
workspaces, projects and people stay, so the sidebar keeps its shape. The same
menu switches accounts: saved accounts are listed with the current one ticked,
plus **Add account** and **Sign out**. Metadata lives in `app_settings`; tokens
are per-account entries in the OS keyring (`pat-<gid>`), and signing in as a
different account clears the task cache before rebuilding.

**Theme.** Catppuccin Macchiato, applied in `theme.rs` right after the component
layer initialises: the library's dark theme is selected first, then every colour
token the widgets read is replaced from the palette (base, mantle, crust, text,
subtext, surface, blue/teal/green/yellow/peach/red). Sidebar and status bar use
mantle and crust, the drawer and popovers use mantle, selected rows use surface1
with a blue accent border, and the list hairlines use surface1 so they read as
separators against the base background. Every annotation colour Asana emits
(yellow, yellow-orange, yellow-green, orange, red-orange, crimson, pink,
hot-pink, magenta, purple, violet, indigo, blue, sky, aqua, blue-green, teal,
green, lime and cool-gray) maps onto the same palette in `theme::annotation`;
avatars take a stable colour from a hash of the name.

**Sidebar.** Workspace avatar and name; Inbox with an unread badge; the project
list with an active highlight and a sync dot. A workspace switcher is
**[DEFERRED]**, and My Tasks is **[DEFERRED]** (the core command remains).

**Header.** Container title, Refresh (spinner while syncing, clicks ignored),
Search, and one view toggle: its icon and tooltip name the mode it switches to
(Kanban for list, List for board) and a click flips the mode. There is no
"+ Add Task" and no `N` quick-add (**[DEFERRED]**).

**List view.** `v_virtual_list` with 46 px rows: a 16 px horizontal inset, a
checkbox, a title capped at 460 px and truncated, up to two custom-field chips
(Priority, Status) tinted with the enum option's Asana colour (four at most, then "+N"; only the
fields the viewed project declares), a due chip,
a subtask-count chip and the assignee cluster: a coloured initial plus the name,
capped and truncated so it cannot crowd the title. The due chip reads Yesterday
(red), Today (yellow), Tomorrow (green) and otherwise the short date ("Nov 30")
in normal text; past dates are red. The move button (`ArrowRightLeft`), the due
chip and the assignee all open the same dropdown as a field chip: sections with
the current one checked, quick due dates, and the user list. Board cards carry the
same three menus, and a chip with enum options opens the option list. Each row and each
section header carries a one-pixel hairline, so a long list reads as rows instead
of a block of text. Section headers are 40 px with a chevron and a count;
clicking one folds that section's tasks while leaving its header and the other
sections in place. The whole row opens the drawer.

**Board view.** One column per section plus a "No section" column, each with a
name and count header and card shells. Column width is derived from the window and
section count and clamped to 220-360 px, so wide windows distribute the columns
and narrow ones scroll. Cards carry the same custom-field chips, the due chip, the
subtask count and the assignee avatar, so the board says as much as the list; the
chip row wraps and each chip is capped at 120 px, so a long value or a narrow
column cannot push the card past its column. The list row clips instead of
painting outside the pane.
Drag-and-drop is **[DEFERRED]**; the section picker in the drawer is the
acceptance path.

**Drawer.** Fixed width clamped to 300-440 px from the viewport (**[DEFERRED]**:
user-resizable). Property rows for due date, assignee and section with a leading
icon. The due row is the calendar picker again: clicking the date opens the
calendar (formatted `%Y-%m-%d`), and a caret beside it opens the quick menu
(Today, Tomorrow, Next week, Clear). Assignee and section open the same dropdown
as the custom fields: Unassigned plus the workspace users, and the project's
sections with the current one checked. Below the property rows, a **Projects**
section lists each project the task belongs to as a collapsible group: chevron,
coloured square, name, and the project's own section dropdown (the detail load
fetches the sections of every project the task belongs to, and a move targets that
project even when it is not open), and the open group lists the
custom fields that project declares, editable in place. Attribution comes from
`GET /projects/{gid}/custom_field_settings`; a definition with no project list has
not been read yet, so it is not shown under a project. The header has no title text: it leads
with the completion button ("Mark complete" with an open circle, or "Completed"
with a filled one, sending the same optimistic toggle the row checkbox uses), then
copies the task link and closes. The link is
`https://app.asana.com/0/0/{task_gid}/f`, and copying it confirms with a toast.
Custom
fields render under the section row, every field the projects declare: a chip
whose field has options is clickable and opens a dropdown anchored at the click
(the same dropdown serves
the list and the board; it is drawn in a `deferred` overlay, because absolute
children of the root flex take part in its layout instead of floating over it),
choosing an option sends `SetCustomField` with one
option, which updates the cache optimistically and `PUT`s the field gid or an
array for a multi-select; text, number and date fields are read-only chips. A
cached field without a gid still matches its definition by name. Definitions come
from both `GET /workspaces/{gid}/custom_fields` and
`GET /projects/{gid}/custom_field_settings`, because Asana keeps library and
project-local fields in separate lists; the two are merged by field gid and
cached per workspace. The pane is
clipped and its content sits in an absolutely sized scroll box, so a long detail
scrolls and never paints over the status footer. The definitions come from
`GET /workspaces/{gid}/custom_fields` and are cached per workspace, so the
pickers survive a restart offline. Markdown description with a Textarea editor;
subtasks with per-row completion and inline creation; a comment feed and
composer. Selecting a task mounts the pane immediately and shows a
skeleton in place of the details until the payload arrives, so switching from one
task to another swaps content instead of closing and reopening the drawer. A press
that starts on a row, a card or a header control claims itself, so the
outside-press close does not fire on the way to that control's click; only a press
on genuinely empty chrome dismisses the pane. Both composers empty themselves on submit, so a second press
cannot post the same text again. It closes on Esc, the
close button, and a mouse-down anywhere outside it; clicks inside the drawer,
including its Select popups, leave it open.

**Inbox.** Two sources, one pane.

- **Activity** is Asana's own Inbox, fetched with
  `GET /users/{gid}/notifications?workspace=…` (scope `notifications:read`),
  and mirrored into `notifications` keyed by workspace. Each row follows the web
  Inbox: a read circle on the left (click toggles read and unread, which issues
  `markRead` or `markUnread` for that gid), a bold title taken from the work
  object, a meta line with the actor's coloured avatar, the action and the
  timestamp, and the story text underneath. When a notification carries no work
  object, the title is the humanised `story_resource_subtype` ("Task created",
  "Comment added", or the raw value with underscores turned into words) and the
  meta line drops the action, so the actor is never printed twice. Rows are grouped under day rules
  ("Today", "Yesterday", then the date), newest first. Because the API exposes no
  archive, the split is `Inbox` (unread) and `Read`; `Mark all read` covers
  everything unread.
- A failed load keeps its reason: `InboxLoaded` carries the error beside the
  cached rows, the pane shows it in a banner with a **Retry** button, and the
  empty state says "No notifications loaded" instead of "You are all caught up".
  A token without the scope is toasted once, recorded, and not retried until the
  token changes.
- **System** is the app's own session log: sign-in, sync failures, rejected
  writes, connectivity. Level icons, headline plus body, timestamp, and
  `Clear all`; nothing to mark or archive.

The sidebar badge counts unread Activity rows, comes from the cache before the
first refresh, and is refreshed after bootstrap, on every poll tick, on window
refocus and whenever the pane is opened.

**Command palette.** An in-memory index of cached tasks, ranked by the local
scorer in `search.rs` (prefix and word-start weighted). `component::command` is
**[DEFERRED]**; so are quick actions such as New Task and Sync Now.

**Keyboard.** Esc closes the palette or drawer. Cmd/Ctrl+K toggles the palette;
the binding is registered on the shell root and therefore needs a focused element
to dispatch. Enter commits whatever input has focus: the PAT gate signs in, the
subtask composer creates, the comment composer posts, and the palette opens its
best hit. Input subscriptions carry no window, so the intent is recorded and
finished by the next render, which has one. The palette has no arrow-key
selection.

**Sync affordances.** While syncing, the content pane and drawer dim to 55%, the
Refresh button shows a spinner, and a 2 px accent line marks activity. A
`ViewTasksLoaded` payload for a container other than the active one is dropped
rather than rebinding the pane, and only the first snapshot adopts the container
and view mode.

### 5.3 Presentation invariants

- Element ids are stable and unique per frame; labels inside helpers use
  content-derived ids (guardrail 4).
- Drawer selection is tracked by gid, with a pending-request gid so a late
  response cannot reopen a closed drawer.
- Palette entries update on create, update, delete and temp-id replacement.
- Errors surface as a toast, an Inbox entry and, for warnings and errors only, a
  line in the status footer that clears on the next successful refresh.
- Every clickable surface shows the hand cursor: buttons, checkboxes, sidebar
  rows, task rows, board cards, palette hits and Inbox rows. The component default
  is the arrow, so the shell routes those constructors through small helpers in
  `app.rs`.

---

## 6. Acceptance gates

These are the checks that must pass before a milestone is called done. They
describe the current, runnable suite (114 tests: 28 transport, 20
cache/optimistic/sync, 16 engine, 39 shell, 11 app unit — 4 ranking, 4 Inbox
labels, 1 field-chip label and 2 annotation-colour checks), not an aspiration.

**Milestone 1 - transport.**

- Wiremock coverage: envelope unwrapping, `limit=100`, `next_page.path`
  verbatim, 429 retry and its `Retry-After` delay, the initial 412 and an
  expired-token 412, `has_more`, 401 versus 403, POST not retried on 5xx,
  `data` envelopes for `addProject` and `addTask`, PUT for task updates,
  `archived=false` on the project list, the Inbox page with its enum
  `opt_fields`, and `markRead` returning `failed_gids`.
- `cargo fmt-check` and `cargo lint` clean.

**Milestone 2 - core.**

- Multi-homed memberships and synthesized section ordering.
- Optimistic rollback, queue cascade, pending restore from `raw_json`.
- 23.5 h token recrawl (asserted against the container refetch) and tombstone
  handling.
- My Tasks fallback never calls `/events`.
- Echo suppression of our own write, story-event feed refresh, and one row per
  posted comment.
- Subtask creation stays out of the project list, on the wire and in the cache.
- The Inbox round-trips through the cache (newest first, read state, workspace
  slice replaced) and loads from the API on bootstrap.

**Milestone 3 - shell.**

- `#[gpui_kit::test]` state tests: auth transitions, stale `view_id` drop,
  stale container payload drop, drawer open and close rules, both Inbox sides
  (server rows and the System log), marking one and all read, toggling a row back
  to unread and the load-error banner, palette open and Enter, an unlisted task
  never becoming a row, a posted comment rendering once, switching tasks without
  unmounting the drawer, the single view toggle, the Catppuccin Macchiato tokens,
  and custom-field chips in both views; plus unit tests for the Inbox labels.
- The application builds with `cargo build -p asana-app`.
- The benchmark procedure in 1.1 reports within the budgets on the reference
  machine.

**Milestone 4 - drawer and palette.**

- Optimistic edits, subtask creation and comment posting reconcile with the mocked
  API and survive a restart (manual check against a live workspace).
- Palette ranks cached tasks and opens the selected task.

**Milestone 5 - board and release.**

- Board columns, cards and the section picker behave as in 5.2.
- CI runs the full suite on `windows-latest` **and** builds
  `cargo build --release -p asana-app` there (the Windows runners ship the SDK;
  the reference machine cannot do this locally). **[REQ]**: this job does not exist
  yet; until it does, Milestone 5 is not complete.

### 6.1 Hardening backlog (not gates)

Deliberately tracked outside the gates, because they are improvements rather than
current behaviour:

- A kill-mid-mutation recovery test and a temp-to-real gid event test.
- Page-level `SyncStateChanged.progress` reporting.
- Cross-project move UI (the client branch exists).
- Parallel per-task dispatch, replacing the sequential command loop.
- Arrow-key selection in the palette.
- A `tokio::time::pause` variant of the 429 test: the real-clock test asserts the
  delay, but a paused clock cannot be used while an in-process HTTP exchange is
  pending without tripping reqwest's own timeout.
- Category filters over `story_resource_subtype` inside the Activity list, and
  an "unread only" toggle beyond the current Inbox/Read split.

---

## 7. Deferred and out of scope (v1)

- **Workspace switcher**: the core supports `SelectWorkspace`; the shell shows
  one workspace.
- **My Tasks** in the shell: the core fallback exists, the navigation entry does
  not.
- **Quick add** at the container level, including the `N` shortcut and a header
  "+ Add Task" button.
- **Due time** editing (`DueUpdate::DateTime` is reserved).
- **User-resizable drawer** and drag-and-drop on the board.
- **Palette** on `component::command` with quick actions.
- **Cross-project task moves** from the UI.
- **Tags, favourites, offline mutation queue, OAuth and multi-account, task
  delete, comment edit/delete, custom fields, portfolios, goals, webhooks.**
- **Code generation** from the trimmed OAS; hand-written models are the v1
  contract.
- **Inbox archive and browser-push preferences.** The Notifications API returns
  active, unarchived notifications for the authenticated user and offers only
  read/unread, so the Activity list splits on read state and the web app's
  browser-notification preference matrix stays out of scope.

---

## 8. Changelog: previous revision (SPEC3) to SPEC4

Each correction is grounded in a measurement, the vendored OAS, or the code.

| # | Previous (SPEC3) | SPEC4 | Why |
|---|-------|-------|-----|
| C1 | Startup < 100 ms from `main()` | Two budgets: at most 800 ms total, at most 50 ms window-visible to first row | Measured 589.3 ms, of which 546 ms is platform work; the old target cannot be met by application code. |
| C2 | "Window opens immediately (< 30 ms)" | Removed; platform cost reported as about 546 ms | Measured: 419 ms for window and DirectX device creation alone. |
| C3 | Retry policy lists `PATCH` as idempotent | `PUT` is the task-update verb; `PATCH` does not exist | The OAS declares get/put/delete on `/tasks/{task_gid}`; a PATCH request returns 404. |
| C4 | Apache-2.0 attribution | MIT (upstream licence) | The pinned repository ships MIT; `specs/SOURCE.md` records it. |
| C5 | `NotFound` unit variant | `NotFound { message }` | The client carries Asana's message; the code and tests do that. |
| C6 | `last_container_gid` setting | `active_container_gid` | That is the key the code and the fixture have always written. |
| C7 | One schema version | Schema v2 with the pending-row partial index | Migration v2 exists and is tested. |
| C8 | `pending_mutations` required | Table dropped | Crash recovery uses `raw_json`; nothing ever wrote the table, so the schema no longer creates it. |
| C9 | Per-task FIFO so mutations never race | Sequential command loop; the queue is bookkeeping | The engine awaits each command, so writes are serialized by construction. |
| C10 | Restore pending rows and re-fetch those gids | Restore from `raw_json`; the next poll reconciles | No forced refetch is implemented; state converges on the next sync. |
| C11 | `SyncStateChanged { progress }` as pages land | `progress` is reserved and always `None` | Nothing produces it; stating otherwise was fiction. |
| C12 | My Tasks view with periodic re-fetch | Core fallback only; the shell has no such entry | Removed at the product owner's request. |
| C13 | `Resizable` drawer | Fixed width clamped to 300-440 px | The drawer is not user-resizable. |
| C14 | Collapsible section headers | Headers with a chevron and count that fold their own tasks | Delivered after the initial SPEC4 pass. |
| C15 | Header "+ Add Task" and `N` quick-add | Deferred with the rest of container-level creation | Not implemented. |
| C16 | Due-time path for `due_at` | Deferred; the enum variant is reserved | No UI produces a due time. |
| C17 | Palette built on `component::command` | Local scorer; the component is deferred | The palette is a custom list with a tested scorer. |
| C18 | Generated types checked in | Hand-written typed models; codegen deferred | Codegen was never part of the delivered client. |
| C19 | `nucleo-matcher` dependency | No such dependency; local scorer | The app never linked it. |
| C20 | `sysinfo` as a dev-dependency | Normal dependency | The RSS bench is in `src`, so it cannot be a dev-dependency. |
| C21 | Sidebar workspace `Select` | Deferred; `SelectWorkspace` remains core-only | No switcher exists. |
| C22 | `--bench-startup` skips network sync | First paint must not wait for the network; bootstrap may run concurrently | This is what the app actually does and what the measurement needs. |
| C23 | Paused-clock 429 tests in the M1 gate | Hardening backlog | No such test exists; the retry path is covered with a short backoff. |
| C24 | Kill-mid-mutation and temp-id tests in the M2 gate | Hardening backlog | Neither exists. |
| C25 | Release build in the M5 gate (implicitly local) | Explicit CI job on `windows-latest`; local release is not possible | The reference machine lacks the HLSL compiler the GPUI release build needs. |
| C26 | App icon required | Deferred; the option is X11-only | Windows builds cannot set it through `WindowOptions`. |
| C27 | Notifications via `push_notification` only | Plus an Inbox with Activity/Archive, groups, archive and clear | Implemented after the SPEC3 review. |
| C28 | Cmd/Ctrl+K with no caveat | Bound at the shell root; needs a focused element | Element-level actions dispatch through the focus path. |
| C29 | Asana free and paid tiers quoted | Budget stated as 100 req/min, burst 10, without quoting tiers | The tree only needs its own budget; quoting tiers adds unverifiable detail. |
| C30 | Favourites endpoint unmentioned | Recorded as existing but out of scope | OAS line 70212 of the vendored copy. |

---

## Appendix A: reference environment and measurements

- OS: Windows 11, GNU toolchain (no MSVC linker on the reference machine).
- rustc and cargo 1.99.1; `gpui-kit` 0.11.0 over `gpui-pre` 0.3.14.
- GPU: AMD Radeon integrated; Direct3D 11.1 feature level.
- Bench profile: `bench-ui` (release with debug assertions, no HLSL step).
- Startup: 589.3 ms to the first painted cached row, 18 ms from window visible to
  that row, 65.1 MiB RSS, active project 836 rows from a 10,000-task fixture.
- Phase breakdown: 8.6 ms tracing, 14.9 ms core thread, 141.8 ms app callback,
  152.3 ms GPUI Kit init, 571.5 ms window opened.
- Debug profile: 626.7 ms and 79.7 MiB; the difference is dominated by GPU
  initialisation.

## Appendix B: OAS facts

- Pinned commit `466e40b476c01ed5e50543a5616bc83d136aba14`, SHA-256
  `48609ae9b7e203fc352cc47f72ac8804aba491ddf1409ec873480f2278ae6131`, 3.5 MB.
- 42 paths and 113 components after trimming (86 schemas, 19 parameters, 6
  responses, 2 security schemes), 14 tags, about 881 KB; byte-identical across
  runs. The keep list is a development superset, selected per operation.
- The Notifications API is declared and public: `GET /users/{user_gid}/notifications`
  (scope `notifications:read`, workspace required, newest-first, active and
  unarchived, 50 per page) plus `markRead`/`markUnread`
  (`notifications:write`, 1-50 gids, `failed_gids` in the response).
- No `GET /users/me`; integer response keys; favorites endpoint exists; security
  requirements and root tags live outside the reference graph and must be copied
  explicitly; compact schemas do not declare `opt_fields` additions; MIT licence.
