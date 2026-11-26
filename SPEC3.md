> **Superseded.** [SPEC4.md](SPEC4.md) is the authoritative design document; this revision is kept for provenance and for the conformance record in [SPEC-AUDIT.md](SPEC-AUDIT.md).

# Project Specification: `asana-rs` (Native Rust Asana Client with GPUI)

**Version:** SPEC3 — supersedes `SPEC.md` and `SPEC2.md`. Every change from SPEC2 is listed in §8 (Changelog), with the errata item that motivated it.

---

## 1. Objective & Non-Negotiables

Build a fast, lightweight, native desktop Asana client in Rust using **GPUI (`gpui-kit`)**, **SQLite (`rusqlite`)**, and **Tokio (`reqwest`)**, strictly avoiding Electron/WebView bloat.

### 1.1 Target Performance & Resource Budget (Release Build)

- **Startup to interactive cached render:** < 100 ms measured from `main()` entry to the first frame displaying cached tasks, against a seeded **10,000-task** SQLite database (instrumented via `--bench-startup`). The window itself opens immediately (< 30 ms) and populates on `CoreEvent::SnapshotLoaded` — the first paint is a skeleton, not cached rows.
- **Memory footprint:** < 80 MB RSS during normal browsing of a 10k-task workspace.
- **Single native binary:** no bundled browser, no Node/JS runtime.

### 1.2 Hard Guardrails for the Coding Agent

1. **Single GPUI Dependency (`gpui-kit`).**
   - Pin `gpui-kit = "=0.11.0"` in workspace dependencies, `features = ["component", "assets"]`. Dev-dependencies add `"test-support"` (required for `#[gpui_kit::test]`).
   - **Do NOT add `gpui` or `gpui-component` directly.** `gpui-kit` pins the matching GPUI snapshot and re-exports `gpui_kit::*`, `gpui_kit::component::*`, `gpui_kit::base::*`, and `gpui_kit::assets::Assets`.
   - `open_window` already wraps the app view in the `Root` view, which mounts notifications/dialogs/sheets. Do not construct `Root` manually.
2. **Never Invent `gpui-kit` APIs.**
   - Do not guess GPUI or `gpui_kit::component` signatures from memory or old Zed snippets.
   - Before implementing any widget (`Sidebar`, `VirtualList`, `DataTable`, `DatePicker`, `Select`, `Input`, `Textarea`, `Command`, `TextView`, `Resizable`, `Label`, `Checkbox`, `Button`, `Icon`), read the targeted page `https://gpui-kit.com/component/{name}.md` or `https://gpui-kit.com/base/{name}.md` (do **not** fetch the full 39 KB `llms.txt` index), or read the pinned crate sources under `$CARGO_HOME/registry/src/`. Known-correct imports:
     - `use gpui_kit::component::command::{Command, CommandItem, CommandGroup, CommandState};`
     - `use gpui_kit::component::text::{markdown, TextView};` with `TextView::markdown("preview", source)`
     - `use gpui_kit::component::{notification::{Notification, NotificationType}, WindowExt};` with `window.push_notification((NotificationType::Error, "msg"), cx)`
   - Use `Label::new(...)` for visible text (screen-reader accessible) rather than bare `.child("...")` strings.
3. **Strict Thread & I/O Separation.**
   - **All** SQLite operations (reads **and** writes) and all HTTP calls (`reqwest`) run exclusively on the single-owner background Tokio runtime thread inside `asana-core`. `rusqlite::Connection` is `!Sync` and must never be opened on, or touched from, the GPUI thread.
   - Bridge Tokio and GPUI via `async_channel`: a GPUI `cx.spawn` task loops on `async_channel::Receiver<CoreEvent>`. Never run `reqwest` directly on GPUI's executor.
4. **Stable `ElementId`s.**
   - Repeated list/board/sidebar elements MUST derive stable `ElementId`s from Asana `gid`s, never a vector index.
   - Verify the exact constructor (`ElementId::name(...)` vs `ElementId::Name(...)`, and the `SharedString` conversion) against the pinned `gpui-kit` 0.11.0 source before writing.
5. **PAT & Secret Hygiene.**
   - Never log tokens via `tracing` or `println!`. Wrap the PAT in a `SecretString` newtype whose `Debug` and `Display` print `"[REDACTED]"`.
   - The `ASANA_PAT` environment fallback is gated behind `#[cfg(debug_assertions)]` and test-only `TokenStore` implementations.
6. **Crash Consistency of Optimistic State.**
   - Every optimistic mutation must be recoverable after process death (see §4.4). The last authoritative server payload stays in `tasks.raw_json`; on `Init`, pending rows are reset from it before `SnapshotLoaded` is emitted.
7. **Asana Write Envelope.**
   - Every Asana write body is `{"data": { ... }}`. Never send bare field objects. Reads are unwrapped, writes are wrapped — this asymmetry is the most common source of 400s.
8. **Verify Every Milestone.**
   - `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` must pass at every gate.

---

## 2. Toolchain, Pins & Workspace Layout

### 2.1 Toolchain & Cargo Configuration

- `rust-toolchain.toml`: pin the **current stable at implementation time**, not edition 2024's floor. Verify the real MSRV of `gpui-kit =0.11.0` before writing code (`cargo add gpui-kit@=0.11.0 --dry-run`, `cargo metadata`, or the crate's `rust-version`) and record the verified version in the README. **Rust 1.85 is only edition 2024's lower bound and is likely too old** for a November 2026 GPUI snapshot.
- Root `Cargo.toml`: `resolver = "3"`, `edition = "2024"`, commit `Cargo.lock`. The `=0.11.0` pin plus a committed lockfile is what keeps "never invent APIs" honest.

```text
asana-rs/
├── .github/workflows/ci.yml
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── README.md                  # records the verified MSRV
├── scripts/
│   ├── trim_oas.py            # deterministic OAS subsetter
│   └── gen_fixture.py         # deterministic 10k-task SQLite fixture
├── specs/
│   ├── SOURCE.md              # pinned commit SHA, SHA-256, Apache-2.0 attribution
│   └── asana_oas.yaml
└── crates/
    ├── asana-api/             # generated models + reqwest AsanaClient + rate limiter
    ├── asana-core/            # SQLite single-owner cache, TokenStore, sync + optimistic engine
    └── asana-app/             # GPUI desktop UI (gpui-kit) + nucleo-matcher search index
```

### 2.2 Workspace Dependencies

**`crates/asana-api`**
- `reqwest` (`json`, `rustls-tls`), `serde` (`derive`), `serde_json`, `thiserror`, `tokio` (`sync`, `time`), `tracing`.
- `[dev-dependencies]`: `wiremock`, `tokio` (`macros`, `rt-multi-thread`).

**`crates/asana-core`**
- `asana-api` (path), `tokio` (`rt-multi-thread`, `sync`, `time`, `macros`), `rusqlite` (`bundled`), `async-channel`, `serde`, `serde_json`, `thiserror`, `tracing`, **`uuid`** (temp ids).
- `keyring = { version = "3.6", default-features = false, features = ["apple-native", "windows-native", "sync-secret-service", "crypto-rust"] }`
  - These are the real 3.6.3 feature names. Confirm against the 3.6.3 docs what happens when **no** store feature is selected: v3 generally **errors** rather than silently no-oping, which is the safer behaviour. `keyring` is at 4.2.0 with a different feature set — staying on 3.6.3 is deliberate. `MemoryTokenStore` keeps CI off DBus/Keychain either way.
- `htmd` (all HTML -> Markdown conversion lives in **core**, not UI).
- `directories` (OS app data/config paths).
- `chrono` (`clock`, `serde`) for `due_at` UTC vs `due_on` local-date comparison and sync-token expiry. Do **not** add `iana-time-zone` separately; `chrono`'s `clock` feature already provides local-time resolution.
- `[dev-dependencies]`: `tempfile`, `wiremock`.

**`crates/asana-app`**
- `asana-core` (path), `gpui-kit` (as pinned above), `async-channel`, `nucleo-matcher`, `chrono` (display formatting), `tracing`, `tracing-subscriber` (`env-filter`).
- `[dev-dependencies]`: `gpui-kit` with `features = ["component", "assets", "test-support"]`, **`sysinfo`** (RSS assertion for `--bench-startup`).

---

## 3. Module 1: `crates/asana-api`

### 3.1 Vendored OAS & Checked-In Codegen

- Fetch `defs/asana_oas.yaml` from a **pinned commit SHA** of `https://github.com/Asana/openapi` (never floating `master`). Record the commit SHA, SHA-256 checksum, and Apache-2.0 attribution in `specs/SOURCE.md`.
- Generate Rust types into `crates/asana-api/src/generated/` with `openapi-to-rust` (`cargo install --locked openapi-to-rust`). Generation is checked in; **no `build.rs`** and no re-download at build time.
- **Trimming Rule:** the full OAS is about 3.5 MB and 460+ schemas. If generating all of it hurts compile time or hits unsupported `anyOf` unions, run the checked-in `scripts/trim_oas.py`, which deterministically subsets `specs/asana_oas.yaml` to `workspaces`, `users`, `user_task_lists`, `projects`, `sections`, `tasks`, `stories`, `events`. Never hand-edit the YAML without updating the script. Two quirks of the upstream document: it does not declare `GET /users/me` (runtime-only, so the client implements it by hand), and its status codes are unquoted integers, so `trim_oas.py` normalises `responses` keys to strings.

### 3.2 `AsanaClient` & Error Mapping

```rust
pub enum ApiError {
    Unauthorized,                                  // HTTP 401 only
    Forbidden { message: String },                 // HTTP 403
    NotFound,                                      // HTTP 404
    InvalidRequest { message: String },            // HTTP 400 / 422
    RateLimited { retry_after: Duration },         // HTTP 429, retries exhausted
    Sync(SyncError),                               // HTTP 412 on /events
    Malformed { message: String },                 // unparseable / missing required field
    Asana { status: u16, errors: Vec<AsanaErrorDetail> },
    Transport(reqwest::Error),
}

pub struct AsanaErrorDetail { pub message: String, pub help: Option<String>, pub phrase: Option<String> }

pub enum SyncError {
    /// 412 on /events. The body always carries a fresh sync token.
    TokenExpired { fresh_token: String },
}
```

- **Error envelope:** parse `{"errors": [{"message", "help", "phrase"}]}` on every non-2xx response.
- **401 vs 403:** only **401** means the token is bad (core clears `TokenStore` and emits `AuthRequired`). **403** is per-resource permission denial — toast only, never clear the PAT. A guest who opens one inaccessible project must not be logged out.

### 3.3 412 Sync-Token Contract

- Asana returns HTTP **412** both on the **initial** `/events?resource={gid}` call (no `sync` parameter) and when a `sync` token is invalid or expired. Both bodies carry a top-level `"sync"` token alongside `"errors"`.
- Single entry point:

```rust
pub struct EventsPage { pub events: Vec<Event>, pub sync: String, pub has_more: bool }

pub async fn get_events(&self, resource_gid: &str, sync_token: Option<&str>)
    -> Result<EventsPage, ApiError>;
```

- A 412 maps to `ApiError::Sync(SyncError::TokenExpired { fresh_token })`. There is **no** `InitialSync` variant: the first call is an ordinary 412 whose token you simply store. A 412 body without `sync` is `ApiError::Malformed` and forces a full recrawl.
- `resource` may be a **task, project, or goal** — **never a user task list** (see §4.5 for the My Tasks fallback).
- One sync token covers at most **100 events**. `has_more == true` means the caller must call `get_events` again with the returned `sync` and append pages.

### 3.4 Rate Limiting & Concurrency Guard

- Global `tokio::sync::Semaphore` capping concurrent in-flight HTTP calls at **4**.
- Global token bucket: steady **100 req/min**, burst **10** — safely below Asana's 150 req/min free tier (paid tiers allow 1,500).
- **Retry-After:** on HTTP 429, sleep for the header value plus jitter and retry, up to 3 attempts, then surface `ApiError::RateLimited`.
- **Retry policy by method:** `429` is retryable for every method (the request was rejected, not processed). `5xx` and timeouts are retryable **only** for idempotent methods (`GET`, `PATCH`, `PUT`, `DELETE`). **Never retry a `POST` on `5xx` or timeout** — a timed-out `POST /tasks` retried would create a duplicate task. Surface `ApiError::Transport` so core rolls back and offers a manual retry.

### 3.5 Envelopes, Pagination & `opt_fields`

- Unwrap `{ "data": T, "next_page": Option<NextPage> }` and paginate via the `offset` cursor with `limit=100`.
- Constants:

```rust
pub const TASK_LIST_FIELDS: &str = "gid,name,completed,due_on,due_at,assignee.gid,assignee.name,memberships.project.gid,memberships.section.gid,memberships.section.name,num_subtasks,modified_at";
pub const TASK_DETAIL_FIELDS: &str = "gid,name,completed,notes,html_notes,due_on,due_at,assignee.gid,assignee.name,projects.gid,projects.name,memberships.project.gid,memberships.section.gid,memberships.section.name,parent.gid,parent.name,num_subtasks,modified_at";
```

- **Tags are deliberately excluded in v1.** There is no `tags` table (see §4.1), so requesting them would silently discard data. Deferred — see §7.

### 3.6 Cross-Project Section Moves

```rust
pub async fn move_task_to_section(
    &self,
    task_gid: &str,
    container_gid: &str,          // project or user_task_list
    target_project_gid: &str,
    target_section_gid: &str,
) -> Result<(), ApiError>;
```

- **Every write body uses the `data` envelope.**
- If the task is **not** yet in `target_project_gid`: `POST /tasks/{task_gid}/addProject` with `{"data": {"project": target_project_gid, "section": target_section_gid}}`.
- If it is already in the project: `POST /sections/{target_section_gid}/addTask` with `{"data": {"task": task_gid}}`. This removes the task from the project's other sections and inserts it at the **top** of the section unless `insert_before` / `insert_after` is supplied.
- **User task lists (My Tasks) have no sections.** Reject that container with `ApiError::InvalidRequest`; a task must be added to a project before it can be placed in a section.
---

## 4. Module 2: `crates/asana-core`

### 4.1 SQLite Schema & Connection Discipline

- One `rusqlite::Connection`, owned by the core worker thread only.
- Pragmas on open: `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=5000`, `foreign_keys=ON`.
- Schema versioning via `PRAGMA user_version` migrations (`migrate_to_v1`, ...).

```sql
app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)
    -- last_workspace_gid, last_container_gid, view_mode (list|board)

workspaces (gid TEXT PRIMARY KEY, name TEXT NOT NULL, is_organization INTEGER NOT NULL)

users (gid TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT)

workspace_users (workspace_gid TEXT NOT NULL, user_gid TEXT NOT NULL,
                 PRIMARY KEY (workspace_gid, user_gid))

projects (gid TEXT PRIMARY KEY, workspace_gid TEXT NOT NULL, name TEXT NOT NULL,
          color TEXT, archived INTEGER NOT NULL DEFAULT 0)
    -- NOTE: no "favorite" column. The Asana Project schema has no such field;
    -- favorites are a separate resource that is out of scope for v1 (see section 7).

sections (gid TEXT PRIMARY KEY, container_gid TEXT NOT NULL, name TEXT NOT NULL,
          position INTEGER NOT NULL)
    -- Asana sections have no position field; synthesize 0..N from API list order.

tasks (gid TEXT PRIMARY KEY, parent_gid TEXT, name TEXT NOT NULL, completed INTEGER NOT NULL,
       due_on TEXT, due_at TEXT, assignee_gid TEXT, assignee_name TEXT, notes TEXT,
       html_notes TEXT, notes_md TEXT, num_subtasks INTEGER NOT NULL DEFAULT 0,
       modified_at TEXT, sync_pending INTEGER NOT NULL DEFAULT 0, raw_json TEXT)

task_memberships (task_gid TEXT NOT NULL, container_gid TEXT NOT NULL, section_gid TEXT,
                  position INTEGER NOT NULL DEFAULT 0,
                  PRIMARY KEY (task_gid, container_gid))
    -- container_gid is a project_gid or a user_task_list_gid. Multi-homed tasks have
    -- one row per project/list, each with its own section_gid and synthesized position.

stories (gid TEXT PRIMARY KEY, task_gid TEXT NOT NULL, created_by_name TEXT, text TEXT,
         html_text TEXT, text_md TEXT, resource_subtype TEXT, created_at TEXT)

sync_tokens (resource_gid TEXT PRIMARY KEY, token TEXT NOT NULL, updated_at INTEGER NOT NULL)
    -- updated_at is Unix epoch seconds.

pending_mutations (id INTEGER PRIMARY KEY, task_gid TEXT NOT NULL, op_json TEXT NOT NULL,
                   created_at INTEGER NOT NULL)
    -- Optional audit/replay trail for crash recovery (see section 4.4).
```

Indexes:

```sql
CREATE INDEX idx_projects_workspace        ON projects(workspace_gid, archived);
CREATE INDEX idx_sections_container_pos    ON sections(container_gid, position);
CREATE INDEX idx_memberships_container_pos ON task_memberships(container_gid, section_gid, position);
CREATE INDEX idx_tasks_parent              ON tasks(parent_gid);
CREATE INDEX idx_tasks_assignee_completed  ON tasks(assignee_gid, completed);
CREATE INDEX idx_stories_task_created      ON stories(task_gid, created_at);
CREATE INDEX idx_tasks_sync_pending        ON tasks(sync_pending) WHERE sync_pending = 1;
```

### 4.2 `TokenStore` Trait

```rust
pub trait TokenStore: Send + Sync {
    fn get_pat(&self) -> Result<Option<SecretString>, AuthError>;
    fn set_pat(&self, token: &SecretString) -> Result<(), AuthError>;
    fn clear_pat(&self) -> Result<(), AuthError>;
}
```

- `KeyringTokenStore`: production, service `"asana-rs"`, user `"pat"`.
- `MemoryTokenStore`: used by **all** unit and integration tests so CI never touches DBus, Keychain, or the Windows Credential Manager.

### 4.3 Commands, Events & Payloads

Define everything below in Milestone 2, **before** any UI code is written.

```rust
pub type ViewId = u64;   // monotonic; bumped on container/workspace change

pub enum DueUpdate { Date(String), DateTime(String), Clear }

pub enum CoreCommand {
    Init,
    SavePat(SecretString),
    SelectWorkspace { workspace_gid: String },
    SelectProject { view_id: ViewId, project_gid: String },
    SelectMyTasks { view_id: ViewId, workspace_gid: String },
    SelectTask { requested_gid: String, task_gid: String },
    RefreshView { view_id: ViewId },
    SetWindowFocused(bool),
    ToggleTaskComplete { task_gid: String, completed: bool },
    CreateTask {
        container_gid: Option<String>,
        section_gid: Option<String>,
        parent_gid: Option<String>,           // inline subtask creation
        name: String,
        notes: Option<String>,
        due: Option<DueUpdate>,
        assignee_gid: Option<String>,
    },
    UpdateTask {
        task_gid: String,
        name: Option<String>,
        notes: Option<String>,
        due: Option<DueUpdate>,               // None = unchanged; Clear = null both
        assignee_gid: Option<Option<String>>, // None = unchanged, Some(None) = unassign
    },
    MoveTaskToSection { container_gid: String, task_gid: String, target_section_gid: String },
    AddComment { task_gid: String, text: String },
    SaveViewMode(ViewMode),
    Shutdown,
}

pub enum CoreEvent {
    AuthRequired { reason: Option<String> },
    AuthSucceeded { me: UserSummary },
    SnapshotLoaded {
        workspaces: Vec<WorkspaceSummary>,
        active_workspace_gid: Option<String>,
        projects: Vec<ProjectSummary>,
        users: Vec<UserSummary>,
        active_container_gid: Option<String>,
        view_id: ViewId,
        sections: Vec<SectionSummary>,
        tasks: Vec<TaskListItem>,
        searchable_tasks: Vec<SearchTaskEntry>,
        view_mode: ViewMode,
    },
    WorkspaceDataUpdated {
        workspace_gid: String,
        projects: Vec<ProjectSummary>,
        users: Vec<UserSummary>,
    },
    ViewTasksLoaded {
        view_id: ViewId,
        container_gid: String,
        sections: Vec<SectionSummary>,
        tasks: Vec<TaskListItem>,
        from_cache: bool,
    },
    TaskDetailLoaded {
        requested_gid: String,
        task: TaskDetail,
        subtasks: Vec<TaskListItem>,
        stories: Vec<StoryItem>,
    },
    TaskUpdated { task: TaskListItem, detail: Option<TaskDetail> },
    TaskCreated { container_gid: Option<String>, temp_gid: Option<String>, task: TaskListItem },
    TempIdReplaced { temp_gid: String, gid: String },
    TaskDeleted { task_gid: String },
    StoryAdded { task_gid: String, temp_gid: Option<String>, story: StoryItem },
    SyncStateChanged { syncing: bool, last_synced_at: Option<i64>, progress: Option<(u32, u32)> },
    Toast { level: ToastLevel, message: String },
}
```

**Event delivery rules:**

- The UI keeps `current_view_id` and **drops** `ViewTasksLoaded` when `event.view_id != current_view_id`.
- The UI **drops** `TaskDetailLoaded` when `requested_gid != selected_task_gid`.
- Core replaces a temp primary key in SQLite first, then emits `TempIdReplaced { temp_gid, gid }`. The UI re-keys its selection, drawer, and search index before applying any later event for that task.
- `searchable_tasks` carries **all cached tasks for the active workspace**, not just the current container, so the command palette can find tasks the user is not looking at. It is resent on `SnapshotLoaded` and maintained incrementally by `TaskCreated` / `TaskUpdated` / `TaskDeleted` / `TempIdReplaced`.

Payloads (all `Clone` + `Debug`):

```rust
pub struct WorkspaceSummary { pub gid: String, pub name: String, pub is_organization: bool }
pub struct UserSummary      { pub gid: String, pub name: String, pub email: Option<String> }
pub struct ProjectSummary   { pub gid: String, pub name: String, pub color: Option<String>, pub archived: bool }
pub struct SectionSummary   { pub gid: String, pub name: String, pub position: i64 }
pub struct ProjectRef       { pub gid: String, pub name: String }

pub struct TaskListItem {
    pub gid: String,
    pub name: String,
    pub completed: bool,
    pub due_on: Option<String>,
    pub due_at: Option<String>,
    pub overdue: bool,                     // computed in core, see section 4.6
    pub assignee_name: Option<String>,
    pub num_subtasks: i64,
    pub section_gid: Option<String>,
    pub position: i64,
    pub modified_at: Option<String>,
    pub sync_pending: bool,
}

pub struct TaskDetail {
    pub gid: String,
    pub name: String,
    pub completed: bool,
    pub notes_md: String,                  // html_notes -> Markdown, falling back to notes
    pub due_on: Option<String>,
    pub due_at: Option<String>,
    pub overdue: bool,
    pub parent_gid: Option<String>,
    pub assignee: Option<UserSummary>,
    pub projects: Vec<ProjectRef>,
    pub section_gid: Option<String>,
    pub modified_at: Option<String>,
    pub sync_pending: bool,
}

pub struct StoryItem {
    pub gid: String,
    pub created_by_name: Option<String>,
    pub text_md: String,
    pub resource_subtype: String,
    pub created_at: Option<String>,
    pub sync_pending: bool,
}

pub struct SearchTaskEntry {
    pub gid: String,
    pub name: String,
    pub project_name: Option<String>,
    pub completed: bool,
}

pub enum ViewMode { List, Board }
pub enum ToastLevel { Info, Success, Warning, Error }
```

**`overdue` is computed in core and carried on the wire.** The UI must never re-derive it — it has no timezone context.

### 4.4 Optimistic Mutation Model

- Maintain an in-memory **per-task FIFO queue** so mutations to the same `task_gid` never race on the wire.
- **No offline mutation queue in v1.** Every mutation updates SQLite optimistically and emits `TaskUpdated` / `TaskCreated` / `StoryAdded` immediately, then executes against `AsanaClient` (subject to section 3.4 retry rules). Then either:
  - **Success:** merge the **authoritative server response** into SQLite (replacing `temp:<uuid>` with the real server `gid` for `CreateTask` / `AddComment`), clear `sync_pending`, and emit `TempIdReplaced` when a temp id was retired.
  - **Failure (4xx, exhausted retries, or network down):** execute the explicit `InverseOp` (restore prior task fields, prior `task_memberships` row, or remove the temporary row), emit the authoritative rollback event plus `CoreEvent::Toast { level: Error, .. }`. On `ApiError::Unauthorized` (401) only: clear `TokenStore` and emit `CoreEvent::AuthRequired`; on `Forbidden` (403) toast only.
- **Cascade on failure:** on the first failure for a key (`task_gid` or `temp:<uuid>`), **drop every queued op for that key** instead of executing it. If a later op depends on a different failed entity (a failed `MoveTaskToSection` followed by a section-scoped update), rebase it onto the restored state or drop it and toast.
- **Crash consistency (required):** `InverseOp` must survive process death. The last authoritative server payload is kept in `tasks.raw_json`; on `Init`, **before** emitting `SnapshotLoaded`, reset every row with `sync_pending = 1` from `raw_json` and re-fetch those GIDs from the API. Optionally also record each op in `pending_mutations` for audit/replay. Without this, an optimistic value can outlive the process that could have rolled it back.
- **Echo suppression:** keep `recent_mutations: HashMap<String, MutationStamp>` with `MutationStamp { server_modified_at: String, container_gid: String }`. An entry is cleared **when a successful `/events` poll for that container returns a sync token created after the mutation** — *not* on a wall-clock TTL (30 s is shorter than the 60 s poll interval and would leak duplicates). For each delivered event GID, refetch it and drop the update when the fetched `modified_at <= recent_mutations[gid].server_modified_at`.

### 4.5 Delta Sync Policy

- Only **one** background watcher runs at a time, scoped to the currently selected container.
- **Project containers:** watch `resource={project_gid}` via `/events`.
- **My Tasks (user task lists) are not event-capable** (`resource` must be a task, project, or goal). For a user task list, run a **60 s periodic re-fetch** of `GET /user_task_lists/{gid}/tasks` with `TASK_LIST_FIELDS`, diff by `modified_at`, and skip the sync-token machinery entirely for that view.
- **Interval:** poll every **60 s** (plus or minus 10% jitter). Pause while `window_focused == false`; on refocus, poll immediately if at least 60 s elapsed.
- **Has-more drain:** each tick loops `get_events` while `has_more == true` (append events, carry `sync`), capped at **10 pages per tick** so one burst cannot starve the token bucket.
- **24 h expiry pre-check:** before calling `/events`, if `now - sync_tokens.updated_at >= 23.5 hours` (conservative margin inside Asana's 24 h window), or on `TokenExpired`, perform a full container recrawl and store the fresh token.
- **Event triage:** filter on `event.resource.resource_type` (`task`, `story`, `section`, `project`) and on `event.parent`; ignore types not cached locally. A project subscription bubbles up task, subtask, and story events.
- **Actions:**
  - `deleted` -> delete from `tasks`, `task_memberships`, `stories`.
  - `removed` for the watched container -> delete only that `task_memberships` row.
  - `undeleted` -> re-insert by refetching the GID (otherwise the task stays tombstoned locally).
  - `added` / `changed` -> refetch.
- **Refetch-and-merge:** if 20 or fewer task GIDs changed, refetch each with `TASK_DETAIL_FIELDS`; if more than 20, or any `section` changed, do a paginated container refresh (`limit=100`), emitting `SyncStateChanged { progress }` as pages land.

### 4.6 Timezone & Overdue Rules

- Asana's `due_on` (`YYYY-MM-DD`) and `due_at` (UTC RFC 3339) are **mutually exclusive**: setting one clears the other. `DueUpdate::Clear` nulls both. Never send both in one request.
- Overdue is computed in core, once:
  - If `due_at` is `Some(ts)`: overdue iff `!completed && ts < Utc::now()`.
  - Else if `due_on` is `Some(d)`: overdue iff `!completed && d < Local::now().date_naive()`.
- `html_notes` / `html_text` -> Markdown conversion (via `htmd`) happens in core and is stored in `notes_md` / `text_md`. Unit-test it against Asana's real wrapper snippets such as `<body><strong>...</strong><ul><li>...</li></ul></body>`.
---

## 5. Module 3: `crates/asana-app`

### 5.1 Entry Point & Lifecycle

- Window: title `"Asana"`, default `1280x800`, minimum `900x600`, bundled app icon.
- `--bench-startup`: opens a supplied SQLite path (default: the generated 10k-task fixture), **skips network sync**, and logs elapsed ms from `main()` entry to the first frame that renders task rows, then exits `0`. Verify whether `gpui-kit` 0.11.0 exposes a next-frame hook; if not, set a marker in the `Render` impl on the first draw that contains rows and measure from there. Assert RSS via `sysinfo` in the same run.
- Graceful shutdown: on window close or quit, send `CoreCommand::Shutdown`, cancel active pollers, run `PRAGMA wal_checkpoint(TRUNCATE)`, then exit the thread.

```rust
use gpui_kit::*;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(
                WindowOptions { /* verify fields against the pinned source */ ..Default::default() },
                cx,
                |window, cx| cx.new(|cx| AppShell::new(window, cx)),
            )
            .expect("Failed to open window");
        });
}
```

*(`WindowOptions`, `WindowBounds`, `Bounds::centered`, and `size(px(), px())` must be checked against the pinned `gpui-kit` 0.11.0 source before compiling. `gpui_kit::init(cx)` must run before `open_window` — it registers dialogs, sheets, notifications, tooltips, and theme.)*

### 5.2 Views & `gpui-kit` Component Mapping

- **Core event pump:** inside `AppShell::new`, `cx.spawn` loops on `event_rx.recv().await` and applies events via `this.update(cx, |shell, cx| { ..; cx.notify(); })`, honouring the `view_id` / `requested_gid` drop rules from section 4.3.
- **Auth gate:** PAT `Input` + `Button::new("connect").primary()`, submitted via `CoreCommand::SavePat`, with a loading spinner while `GET /users/me` runs.
- **Left `Sidebar`:** workspace `Select`, "My Tasks" entry, projects list, sync spinner with progress, manual refresh button.
- **Center main pane:**
  - Header: active container title (`Label`), **List / Board** toggle, "+ Add Task", `Cmd/Ctrl+K` palette trigger.
  - **List view:** collapsible section headers plus a virtualized `VirtualList` (or `DataTable`) of rows: `Checkbox`, `Label` title, due-date badge (red when `overdue`), assignee pill, subtask count.
  - **Board view (Milestone 5):** horizontally scrolling columns per section with task cards, **plus both** drag-and-drop between columns **and** a section-picker menu for keyboard accessibility. Before writing DnD, inspect the drag/drop API in the pinned `gpui-kit` / `gpui-pre` source — no widget doc in section 1.2 covers it. If it cannot be made reliable within the milestone budget, the **section-picker menu is the acceptance criterion** and DnD is best-effort polish.
- **Right detail drawer (`Resizable` split panel):** editable title (`Input`), completion toggle, assignee `Select`, `DatePicker` for `due_on`, due-time path for `due_at`, section `Select`. Description renders from pre-converted `notes_md` via `TextView::markdown("desc", md)`, with an edit mode using a multiline `Textarea`. Subtasks list plus inline quick-add (`CreateTask` with `parent_gid: Some(task.gid)`). Comments feed plus composer. Closes on `Esc` or `X`.
- **Command palette (`Cmd/Ctrl+K`):** `gpui_kit::component::command` (`Command`, `CommandState`, `CommandGroup`, `CommandItem`), backed by an **in-memory `nucleo-matcher` index** updated on `SnapshotLoaded` / `TaskCreated` / `TaskUpdated` / `TaskDeleted` / `TempIdReplaced` — zero SQLite round-trips per keystroke. Include quick actions: New Task, Sync Now, Toggle List/Board.
- **Notifications:** `window.push_notification((NotificationType::Error, msg), cx)` via the `WindowExt` trait; `Root` is already mounted by `open_window`.
- **Keyboard:** `Esc` closes the drawer/modal; `N` opens quick-add when no input is focused; `Cmd/Ctrl+K` opens the palette.

---

## 6. Phased Implementation Plan & Acceptance Gates

Execute strictly in order. **Do not advance** until every check in the current gate passes.

### Milestone 1: Repo, CI, Pinning & `asana-api`

- Initialize git, `rust-toolchain.toml` (verified stable), workspace `Cargo.toml` (`resolver = "3"`), `.github/workflows/ci.yml`.
  - **CI matrix:** `windows-latest` plus `ubuntu-latest` (macOS optional). On Ubuntu install GPUI build dependencies first (`libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev libfontconfig1-dev libvulkan-dev libegl1-mesa-dev libssl-dev pkg-config python3`) and cache with `Swatinem/rust-cache@v2`. If GPUI linking is unstable on Linux runners, keep `asana-api` plus `asana-core` on both OSes and run `asana-app` checks on Windows only — state which in the workflow.
  - **OAS reproducibility job:** a second job (`oas-trim`, `ubuntu-latest`) installs Python 3.12 plus `scripts/requirements.txt` (PyYAML), runs `scripts/trim_oas.py` twice and compares the outputs byte for byte, verifies the trimmed document (OpenAPI version present, `/events` retained, response codes are strings, the 412 response still carries `sync`, and the required schemas exist), then uploads the trimmed spec as a build artifact.
- Vendor `specs/asana_oas.yaml` (pinned commit SHA, checksum, `specs/SOURCE.md`) and generate `crates/asana-api/src/generated/`.
- Implement `AsanaClient`: typed `ApiError`, `SyncError::TokenExpired { fresh_token }`, semaphore (4) plus token bucket (100/min), 429 `Retry-After` with method-aware retry rules, `data`-enveloped writes, `limit=100` pagination, `opt_fields` presets, `move_task_to_section`.
- **Gate**
  - `wiremock` tests pass for: pagination (`limit=100`); 429 retry with `Retry-After` on a paused clock (`tokio::time::pause()`); 412 with a fresh `sync` token (both the initial call and an expired token); `has_more` page draining; `401 -> Unauthorized` versus `403 -> Forbidden` (no PAT clear); `POST` not retried on 5xx; `data`-enveloped `addProject` / `addTask` bodies.
  - `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean.

### Milestone 2: `asana-core` Cache, Auth & Optimistic Engine

- SQLite schema (`task_memberships`, `workspace_users`, `app_settings`, `raw_json`, indexes, WAL, `user_version` migrations); `TokenStore` (`KeyringTokenStore` plus `MemoryTokenStore`); `CoreCommand` / `CoreEvent` / payloads; per-task optimistic queue with `InverseOp` rollback, cascade-on-failure, crash recovery, and echo suppression; delta-sync watcher with My Tasks fallback, `has_more` drain, 24 h token expiry, and tombstones; `htmd` conversion into `notes_md` / `text_md`.
- **Gate** — `cargo test -p asana-core` (using `tempfile`, `MemoryTokenStore`, `wiremock`) passes for:
  - multi-homed task memberships and synthesized section ordering;
  - optimistic rollback on 4xx, including the queued-op cascade;
  - crash recovery (kill mid-mutation, then `Init` restores from `raw_json` / `pending_mutations`);
  - echo suppression across a full poll cycle;
  - 24 h token expiry triggering a full recrawl;
  - deleted / removed / undeleted tombstone handling;
  - My Tasks fallback refresh (no `/events` call);
  - temp -> real gid replacement event;
  - `htmd` snapshot tests.

### Milestone 3: `asana-app` Shell, Auth, Sidebar & List View

- `AppShell` with the `async_channel` event pump, `view_id` / `requested_gid` stale-event filtering, auth gate, left sidebar, center list grouped by section, graceful shutdown WAL checkpoint.
- **Gate**
  - `cargo test --workspace` passes, including `#[gpui_kit::test]` UI state tests for stale-`view_id` drop and the auth transition; `cargo build -p asana-app` clean.
  - `--bench-startup` against the generated 10k-task fixture reports **< 100 ms** release startup and **< 80 MB** RSS via `sysinfo`.

### Milestone 4: Task Detail Drawer, Subtasks, Quick Add & Command Palette

- Right `Resizable` drawer (title edit, `DatePicker` / due-time, assignee and section `Select`, `TextView` Markdown plus edit toggle, inline subtask creation, story feed plus composer); `Cmd/Ctrl+K` `Command` palette on the `nucleo-matcher` index.
- **Gate:** `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass; optimistic edits, subtask creation, and comment posting reconcile with the mocked or live API and survive an app restart (proving persistence).

### Milestone 5: Kanban Board & Release Polish

- List / Board toggle with per-section columns, task cards, drag-and-drop **plus** the keyboard section-picker, focus-aware poll pause/resume, and `gpui-kit` toast notifications.
- **Gate:** full CI (`fmt`, `clippy -D warnings`, `test --workspace`), `cargo build --release -p asana-app`, and `--bench-startup` (10k tasks) within the `< 100 ms` / `< 80 MB` targets.

---

## 7. Deferred / Out of Scope (v1)

- **Tags** — no `tags` table; excluded from `TASK_DETAIL_FIELDS`. Add a full read/write path when the UI renders them.
- **Project favorites / starred** — the Asana `Project` schema has no `favorite` field. Favourites live behind `GET /users/{user_gid}/favorites`, which returns a mixed resource list needing its own table. No `favorite` column in v1.
- **Offline mutation queue** — mutations require connectivity; failures roll back with a toast.
- **OAuth / multi-account** — PAT only, single account.
- **Task delete, comment edit/delete** — no `CoreCommand` for these in v1.
- **Custom fields, portfolios, goals, webhooks** — not cached, not synced.

---

## 8. Changelog — SPEC2 to SPEC3

| # | Change |
|---|--------|
| E1 | All write bodies explicitly use the `data` envelope; `move_task_to_section` rejects user task lists. |
| E2 | Single `get_events` entry point; `has_more` drawn to the 100-event cap; `resource` cannot be a user task list; `InitialSync` variant removed. |
| E3 | 401 and 403 split — only 401 clears the PAT. |
| E4 | Method-aware retry policy; `POST` never retried on 5xx or timeout. |
| E5 | Tags dropped from `TASK_DETAIL_FIELDS` for v1 (no table existed). |
| E6 | `projects.favorite` removed (not a real API field). |
| E7 | `tasks.raw_json` restored plus `pending_mutations`; crash recovery required in section 4.4. |
| E8 | `TempIdReplaced` event and temp -> real re-keying rules. |
| E9 | Cascade-on-failure rule for the per-task FIFO. |
| E10 | Echo suppression keyed to poll boundaries, not a 30 s TTL. |
| E11 | My Tasks fallback, `has_more` drain, `undeleted` handling, event type triage, `limit=100`. |
| E12 | All payload structs defined; `overdue` computed in core. |
| E13 | `requested_gid` on `TaskDetailLoaded` with a drop rule. |
| E14 | DnD doc pointer; section picker named the acceptance criterion. |
| E15 | `DueUpdate` enum replaces the nested-Option pair; `CreateTask` gained notes/due/assignee. |
| E16 | `searchable_tasks` scope defined (all cached tasks, workspace-scoped). |
| E17 | Toolchain pinned to current stable with MSRV verification, not 1.85. |
| E18 | keyring feature note corrected; keyring 4.x noted. |
| E19 | CI OS matrix and Linux GPUI dependencies specified. |
| E20 | `uuid` and `sysinfo` added; fixture generator script; paused-clock retry tests; bench hook verified. |
| E21 | Milestone gates updated to match the contracts above. |