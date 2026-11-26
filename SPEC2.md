> **Superseded.** This draft precedes the review recorded in [SPEC2-ERRATA.md](SPEC2-ERRATA.md); the authoritative design document is [SPEC4.md](SPEC4.md). Do not implement from this file.
# Project Specification: `asana-rs` (Native Rust Asana Client with GPUI)

## 1. Objective & Non-Negotiables
Build a fast, lightweight, native desktop Asana client in Rust using **GPUI (`gpui-kit`)**, **SQLite (`rusqlite`)**, and **Tokio (`reqwest`)**, strictly avoiding Electron/WebView bloat.

### Target Performance & Resource Budget (Release Build)
- **Startup to interactive cached render:** < 100 ms measured from `main()` entry to first frame displaying cached tasks against a seeded **10,000-task** SQLite database (via `--bench-startup` instrumentation). Window opens immediately (< 30 ms) and populates upon `CoreEvent::SnapshotLoaded`.
- **Memory footprint:** < 80 MB RSS during normal browsing of a 10k-task workspace.
- **Single native binary:** No bundled browser, no Node/JS runtime.

### Hard Guardrails for the Coding Agent
1. **Single GPUI Dependency (`gpui-kit`):**
   - Pin `gpui-kit = "=0.11.0"` in workspace dependencies (`features = ["component", "assets"]`; dev-dependencies add `"test-support"` for `#[gpui_kit::test]`).
   - **Do NOT add `gpui` or `gpui-component` directly**, as `gpui-kit` pins the exact matching GPUI snapshot and re-exports `gpui_kit::*`, `gpui_kit::component::*`, `gpui_kit::base::*`, and `gpui_kit::assets::Assets`.
2. **Never Invent `gpui-kit` APIs:**
   - Do NOT guess GPUI or `gpui_kit::component` method signatures from memory or old Zed snippets.
   - Before implementing any widget (`Sidebar`, `VirtualList`, `DataTable`, `DatePicker`, `Select`, `Input`, `Command`, `TextView`, `Resizable`, `Label`, `Checkbox`), inspect:
     - the targeted per-component doc `https://gpui-kit.com/component/{name}.md` (avoid fetching the full 39 KB index unless needed), OR
     - the downloaded `gpui-kit` / `gpui-component` crate sources in `$CARGO_HOME/registry/src/`.
   - Use `Label::new(...)` for visible text elements (for screen-reader accessibility) rather than bare `.child("...")` strings where component labels apply.
3. **Strict Thread & I/O Separation:**
   - **All** SQLite operations (both reads AND writes) and all HTTP calls (`reqwest`) MUST run exclusively on the single-owner background `tokio` runtime thread inside `asana-core`. `rusqlite::Connection` is `!Sync` and must never be opened or accessed from the GPUI thread.
   - Bridge `tokio` <-> GPUI via `async_channel` (`cx.spawn` reading `async_channel::Receiver<CoreEvent>`). Never run `reqwest` directly on GPUI's executor.
4. **Stable `ElementId`s:**
   - Repeated list/board/sidebar elements MUST derive stable `ElementId`s from Asana `gid`s. Verify the exact constructor (`ElementId::name(...)` vs `ElementId::Name(...)` / `SharedString` conversion) against the pinned `gpui-kit =0.11.0` source before writing.
5. **PAT & Secret Hygiene:**
   - Never log tokens via `tracing` or `println!`. Wrap tokens in a `SecretString` newtype with redacted `Debug`/`Display` (`"[REDACTED]"`).
   - `ASANA_PAT` env-var fallback is strictly gated to `#[cfg(debug_assertions)]` or explicit test `TokenStore` implementations.
6. **Verify Every Milestone:**
   - Run `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` at every milestone gate.

---

## 2. Toolchain, Pins & Workspace Layout

### Toolchain & Cargo Configuration
- `rust-toolchain.toml`: `channel = "1.85.0"` (minimum required for Rust Edition 2024).
- Root `Cargo.toml`: `resolver = "3"`, `edition = "2024"`, commit `Cargo.lock`.

```text
asana-rs/
├── .github/workflows/ci.yml
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── scripts/
│   └── trim_oas.py          # Deterministic OAS trimmer if full OAS exceeds practical size
├── specs/
│   ├── SOURCE.md            # Pinned commit SHA, SHA-256 checksum, Apache-2.0 attribution
│   └── asana_oas.yaml
└── crates/
    ├── asana-api/           # OpenAPI models + reqwest AsanaClient + rate limiter
    ├── asana-core/          # SQLite single-owner cache, TokenStore, Tokio sync & optimistic engine
    └── asana-app/           # GPUI desktop UI (gpui-kit) + nucleo-matcher search index
```

### Workspace Dependencies
- **`crates/asana-api`:**
  - `reqwest` (`json`, `rustls-tls`), `serde` (`derive`), `serde_json`, `thiserror`, `tokio` (`sync`, `time`), `tracing`.
  - `[dev-dependencies]`: `wiremock`, `tokio` (`macros`, `rt-multi-thread`).
- **`crates/asana-core`:**
  - `asana-api` (path), `tokio` (`rt-multi-thread`, `sync`, `time`, `macros`), `rusqlite` (`bundled`), `async-channel`, `serde`, `serde_json`, `thiserror`, `tracing`.
  - `keyring = { version = "3.6", features = ["apple-native", "windows-native", "sync-secret-service", "crypto-rust"] }` (Note: without explicit store features, `keyring` v3 silently falls back to an in-memory no-op store).
  - `htmd` (HTML `html_notes` / `html_text` -> Markdown conversion lives in **core**, not UI).
  - `directories` (OS app data/config paths).
  - `chrono` (`clock`, `serde`) + `iana-time-zone` (or `time` + `tzdb`) for UTC `due_at` vs local-timezone `due_on` and 24h sync-token expiry checks.
  - `[dev-dependencies]`: `tempfile`, `wiremock`.
- **`crates/asana-app`:**
  - `asana-core` (path), `gpui-kit = { version = "=0.11.0", features = ["component", "assets"] }`, `async-channel`, `nucleo-matcher`, `tracing`, `tracing-subscriber` (`env-filter`), `chrono` (date display formatting).
  - `[dev-dependencies]`: `gpui-kit = { version = "=0.11.0", features = ["component", "assets", "test-support"] }`.

---

## 3. Module Specifications

### Module 1: `crates/asana-api`

1. **Vendored OAS & Checked-In Codegen:**
   - Fetch `defs/asana_oas.yaml` from a **pinned commit SHA** of `https://github.com/Asana/openapi` (do not track floating `master`). Record commit SHA, SHA-256 checksum, and Apache-2.0 attribution in `specs/SOURCE.md`.
   - Generate Rust types into `crates/asana-api/src/generated/` using `openapi-to-rust` (`cargo install --locked openapi-to-rust`).
   - **Trimming Rule:** If generating all ~464 schemas hurts compile times or hits unsupported `anyOf` unions, run a checked-in `scripts/trim_oas.py` that deterministically subsets `specs/asana_oas.yaml` to: `workspaces`, `users`, `user_task_lists`, `projects`, `sections`, `tasks`, `stories`, `events` (and never hand-edit the YAML without updating the script).

2. **`AsanaClient` & Error Mapping (`crates/asana-api/src/client.rs`):**
   - **Typed Error Mapping (`ApiError`):**
     - Parse Asana error envelope `{"errors": [{"message": ..., "help": ..., "phrase": ...}]}`.
     - `ApiError::Unauthorized` (HTTP 401/403)
     - `ApiError::NotFound` (HTTP 404)
     - `ApiError::RateLimited { retry_after: Duration }` (HTTP 429)
     - `ApiError::Sync(SyncError)` (HTTP 412 — see below)
     - `ApiError::Asana { status: u16, errors: Vec<AsanaErrorDetail> }`
     - `ApiError::Transport(reqwest::Error)`
   - **412 Sync Token Contract (`SyncError`):**
     - Asana returns HTTP **412** both on the **initial** `/events?resource={gid}` call (when no `sync` token is sent; response body contains `"sync": "<token>"`) AND when an existing `sync` token is invalid/expired (response body also supplies a fresh `"sync"` token alongside `"errors"`).
     - Distinguish these explicitly in the client API:
       - `get_events_initial(resource_gid) -> Result<String, ApiError>` (expects 412 with `sync` field and returns the initial `sync_token`).
       - `get_events(resource_gid, sync_token) -> Result<EventsPage, ApiError>` where 412 maps to `SyncError::TokenExpired { fresh_token: Option<String> }` (never conflating initial handshake with expired token).
   - **Rate Limiting & Concurrency Guard:**
     - Global `tokio::sync::Semaphore` capping concurrent in-flight HTTP calls to **4**.
     - Global token bucket (steady rate **100 req/min**, burst **10**) staying safely below Asana's 150 req/min free-tier limit.
     - Automatic `429` retry honoring `Retry-After` header (with jitter, max 3 attempts) before surfacing `ApiError::RateLimited`.
   - **Envelopes, Pagination & `opt_fields`:**
     - Unwrap `{ "data": T, "next_page": Option<NextPage> }` and paginate via `offset`.
     - Constants:
       - `TASK_LIST_FIELDS`: `"gid,name,completed,due_on,due_at,assignee.gid,assignee.name,memberships.project.gid,memberships.section.gid,memberships.section.name,num_subtasks,modified_at"`
       - `TASK_DETAIL_FIELDS`: `"gid,name,completed,notes,html_notes,due_on,due_at,assignee.gid,assignee.name,projects.gid,projects.name,memberships.project.gid,memberships.section.gid,memberships.section.name,tags.gid,tags.name,parent.gid,parent.name,num_subtasks,modified_at"`
   - **Cross-Project Section Moves:**
     - `move_task_to_section(task_gid, target_project_gid, target_section_gid, is_user_task_list)`:
       - For regular projects, if task is not yet in `target_project_gid`, call `POST /tasks/{task_gid}/addProject` with `{"project": target_project_gid, "section": target_section_gid}`; if already in the project (or moving within a `user_task_list`), call `POST /sections/{target_section_gid}/addTask` with `{"task": task_gid}`.

---

### Module 2: `crates/asana-core`

1. **SQLite Schema & Connection Discipline (`crates/asana-core/src/db.rs`):**
   - Single-owner `rusqlite::Connection` opened on the `asana-core` worker thread only.
   - Pragmas on open:
     ```sql
     PRAGMA journal_mode = WAL;
     PRAGMA synchronous = NORMAL;
     PRAGMA busy_timeout = 5000;
     PRAGMA foreign_keys = ON;
     ```
   - Schema versioning via `PRAGMA user_version` migrations (`migrate_to_v1`, etc.).
   - Tables & Indexes:
     - `app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)` — persists `last_workspace_gid`, `last_container_gid`, `view_mode` (`list` | `board`).
     - `workspaces (gid TEXT PRIMARY KEY, name TEXT NOT NULL, is_organization INTEGER NOT NULL)`
     - `users (gid TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT)`
     - `workspace_users (workspace_gid TEXT NOT NULL, user_gid TEXT NOT NULL, PRIMARY KEY (workspace_gid, user_gid))`
     - `projects (gid TEXT PRIMARY KEY, workspace_gid TEXT NOT NULL, name TEXT NOT NULL, color TEXT, archived INTEGER NOT NULL DEFAULT 0, favorite INTEGER NOT NULL DEFAULT 0)`
     - `sections (gid TEXT PRIMARY KEY, container_gid TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL)`
       *(Note: Asana sections have no `position` field; synthesize `position` from 0..N API list order).*
     - `tasks (gid TEXT PRIMARY KEY, parent_gid TEXT, name TEXT NOT NULL, completed INTEGER NOT NULL, due_on TEXT, due_at TEXT, assignee_gid TEXT, assignee_name TEXT, notes TEXT, html_notes TEXT, notes_md TEXT, num_subtasks INTEGER NOT NULL DEFAULT 0, modified_at TEXT, sync_pending INTEGER NOT NULL DEFAULT 0)`
     - `task_memberships (task_gid TEXT NOT NULL, container_gid TEXT NOT NULL, section_gid TEXT, position INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (task_gid, container_gid))`
       *(Note: `container_gid` holds either a `project_gid` or a `user_task_list_gid`. Multi-homed tasks have one row per project/list, each with its own `section_gid` and synthesized `position`).*
     - `stories (gid TEXT PRIMARY KEY, task_gid TEXT NOT NULL, created_by_name TEXT, text TEXT, html_text TEXT, text_md TEXT, resource_subtype TEXT, created_at TEXT)`
     - `sync_tokens (resource_gid TEXT PRIMARY KEY, token TEXT NOT NULL, updated_at INTEGER NOT NULL)` *(Unix epoch seconds)*.
     - Indexes:
       - `idx_projects_workspace ON projects(workspace_gid, archived)`
       - `idx_sections_container_pos ON sections(container_gid, position)`
       - `idx_memberships_container_section_pos ON task_memberships(container_gid, section_gid, position)`
       - `idx_tasks_parent ON tasks(parent_gid)`
       - `idx_tasks_assignee_completed ON tasks(assignee_gid, completed)`
       - `idx_stories_task_created ON stories(task_gid, created_at)`

2. **`TokenStore` Trait (`crates/asana-core/src/auth.rs`):**
   ```rust
   pub trait TokenStore: Send + Sync {
       fn get_pat(&self) -> Result<Option<SecretString>, AuthError>;
       fn set_pat(&self, token: &SecretString) -> Result<(), AuthError>;
       fn clear_pat(&self) -> Result<(), AuthError>;
   }
   ```
   - `KeyringTokenStore` (production: service `"asana-rs"`, user `"pat"`).
   - `MemoryTokenStore` (used in all unit/integration tests so CI and `cargo test` never touch DBus/Keychain/Credential Manager).

3. **Commands & Events Seam (`crates/asana-core/src/protocol.rs`):**
   Define these types completely in Milestone 2 before writing any UI code:
   ```rust
   pub type ViewId = u64; // Monotonically incremented on container/workspace change

   pub enum CoreCommand {
       Init,
       SavePat(SecretString),
       SelectWorkspace { workspace_gid: String },
       SelectProject { view_id: ViewId, project_gid: String },
       SelectMyTasks { view_id: ViewId, workspace_gid: String },
       SelectTask { task_gid: String },
       RefreshView { view_id: ViewId },
       SetWindowFocused(bool),
       ToggleTaskComplete { task_gid: String, completed: bool },
       CreateTask {
           container_gid: Option<String>,
           section_gid: Option<String>,
           parent_gid: Option<String>, // Supports inline subtask creation
           name: String,
           due_on: Option<String>,
       },
       UpdateTask {
           task_gid: String,
           name: Option<String>,
           notes: Option<String>,
           due_on: Option<Option<String>>,
           due_at: Option<Option<String>>,
           assignee_gid: Option<Option<String>>,
       },
       MoveTaskToSection {
           container_gid: String,
           task_gid: String,
           target_section_gid: String,
       },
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
           task: TaskDetail,
           subtasks: Vec<TaskListItem>,
           stories: Vec<StoryItem>,
       },
       TaskUpdated { task: TaskListItem, detail: Option<TaskDetail> },
       TaskCreated { container_gid: Option<String>, temp_gid: Option<String>, task: TaskListItem },
       TaskDeleted { task_gid: String },
       StoryAdded { task_gid: String, temp_gid: Option<String>, story: StoryItem },
       SyncStateChanged { syncing: bool, last_synced_at: Option<i64> },
       Toast { level: ToastLevel, message: String },
   }
   ```
   *(The UI stores `current_view_id: u64` and discards `ViewTasksLoaded` if `event.view_id != self.current_view_id`.)*

4. **Optimistic Mutation Model, Rollback & Echo Suppression:**
   - Maintain an in-memory per-task FIFO queue inside `asana-core` so mutations to the same `task_gid` never race on the wire.
   - **No cross-session offline mutation queue in v1:** Every mutation optimistically updates SQLite + emits `TaskUpdated` / `TaskCreated` / `StoryAdded` immediately, executes on `AsanaClient` (retrying transient `429`/5xx per client policy), and either:
     - **Success:** Merges the authoritative server response into SQLite (replacing `temp:<uuid>` with the real server `gid` for `CreateTask`/`AddComment`) and clears `sync_pending`.
     - **Failure (4xx, exhausted retries, or network down):** Executes an explicit `InverseOp` (restoring prior task fields, prior `task_memberships` row, or removing the temporary row) -> emits authoritative rollback event + `CoreEvent::Toast { level: Error, ... }`. If `ApiError::Unauthorized`, clears `TokenStore` and emits `CoreEvent::AuthRequired`.
   - **Echo Suppression:** Record `recent_mutations: HashMap<String, Instant>` (30s TTL) keyed by `(entity_gid)` whenever a mutation completes. When `/events` delivers an event for a GID modified within the last 30s whose server `modified_at` is `<=` the recorded mutation's server `modified_at`, skip re-emitting duplicate UI churn.

5. **`/events` Delta Sync Policy:**
   - Only **one** background watcher runs at a time, scoped to the **currently selected `container_gid`**.
   - **Interval:** Poll every **60 seconds** (`±10%` random jitter). Pause polling while `window_focused == false`; on refocus, trigger an immediate poll if `>= 60s` elapsed since last sync.
   - **24h Expiry Pre-Check:** Before calling `/events`, check `sync_tokens.updated_at`. If `now - updated_at >= 23.5 hours` (conservative margin inside Asana's 24h window), or on `SyncError::TokenExpired`, perform a full container recrawl + `get_events_initial` and store the fresh token.
   - **Refetch-and-Merge & Tombstones:**
     - Group changed task GIDs from `/events`: if `<= 20` tasks changed, refetch each via `GET /tasks/{gid}?opt_fields=TASK_DETAIL_FIELDS`; if `> 20` (or if sections changed), do a paginated container refresh.
     - On event `action == "deleted"` -> delete from `tasks` (and `task_memberships`, `stories`). On `action == "removed"` for the watched `container_gid` -> delete only that `task_memberships` row.

6. **Timezone & Overdue Rules:**
   - Asana `due_on` (`YYYY-MM-DD`) and `due_at` (UTC RFC3339 timestamp) are mutually exclusive.
   - Compute overdue cleanly in `asana-core`:
     - If `due_at` is `Some(ts)`: overdue iff `!completed && ts < Utc::now()`.
     - Else if `due_on` is `Some(d)`: overdue iff `!completed && d < Local::now().date_naive()`.

---

### Module 3: `crates/asana-app` (`gpui-kit`)

1. **Application Entry Point & Lifecycle (`main.rs`):**
   - Window config: title `"Asana"`, default size `1280x800`, minimum size `900x600`, bundled app icon.
   - Support `--bench-startup` CLI flag: opens a specified SQLite DB path, skips network sync, logs elapsed ms from `main()` entry to first painted frame containing `SnapshotLoaded` tasks, and exits cleanly with `0` (for automated perf verification).
   - Graceful shutdown: on window close / quit, send `CoreCommand::Shutdown` -> core cancels active pollers and runs `PRAGMA wal_checkpoint(TRUNCATE);` before thread exit.
   ```rust
   use gpui_kit::*;

   fn main() {
       gpui_kit::application()
           .with_assets(gpui_kit::assets::Assets)
           .run(move |cx| {
               gpui_kit::init(cx);
               gpui_kit::open_window(
                   WindowOptions {
                       window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                           None,
                           size(px(1280.0), px(800.0)),
                           cx,
                       ))),
                       ..Default::default()
                   },
                   cx,
                   |window, cx| cx.new(|cx| AppShell::new(window, cx)),
               )
               .expect("Failed to open window");
           });
   }
   ```
   *(Verify exact `WindowOptions` fields against `gpui-kit =0.11.0` source before compiling.)*

2. **Views & `gpui-kit` Component Mapping:**
   - **Auth Gate:** PAT `Input` + `Button` validating via `CoreCommand::SavePat`.
   - **3-Pane Workspace Shell:**
     - **Left `Sidebar`:** Workspace `Select`, "My Tasks" item, Projects list, sync spinner/status, manual Refresh button.
     - **Center Main Pane:**
       - Header: Active container title (`Label`), **List / Board** toggle, "+ Add Task" button, `Cmd/Ctrl+K` Command Palette button.
       - **List View:** Collapsible Section headers + virtualized `VirtualList` (or `DataTable`) rendering rows with `Checkbox`, `Label` title, due-date badge (red when overdue), assignee pill, subtask count.
       - **Board View (Milestone 5):** Horizontal scroll columns per Section, task cards, **plus both** drag-and-drop card transfer between columns **and** a section-picker fallback menu for keyboard accessibility.
     - **Right Detail Drawer (`Resizable` split panel):**
       - Editable title (`Input`), completion toggle, Assignee `Select`, `DatePicker` for `due_on`, Section `Select`.
       - Description rendered via `TextView::markdown(...)` from pre-converted `notes_md` (`htmd`), with Edit mode toggling a multiline `Textarea`/`Input`.
       - Subtasks list + inline subtask quick-add (`CreateTask` with `parent_gid: Some(task.gid)`).
       - Comments (`Story`) feed + comment input.
   - **Command Palette (`Cmd/Ctrl + K`):**
     - Uses `gpui_kit::component::command` (`Command`, `CommandState`, `CommandGroup`) backed by an **in-memory `nucleo-matcher` index** updated on `SnapshotLoaded` / `TaskUpdated` / `TaskCreated` / `TaskDeleted` (zero SQLite round-trip per keystroke).

---

## 4. Phased Implementation Plan & Acceptance Gates

Execute strictly in order. **Do not advance** until every check in the current gate passes.

### Milestone 1: Repo, CI, Pinning & `asana-api`
- Initialize git repo, `rust-toolchain.toml`, workspace `Cargo.toml` (`resolver = "3"`), `.github/workflows/ci.yml` (`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`).
- Vendor `specs/asana_oas.yaml` (pinned commit SHA + `specs/SOURCE.md`) and generate `crates/asana-api/src/generated/`.
- Implement `AsanaClient` with typed `ApiError`, `SyncError::{InitialSync, TokenExpired}`, semaphore (4) + token bucket (100/min), `429` `Retry-After`, pagination, `opt_fields`, and cross-project `move_task_to_section`.
- **Gate:** `wiremock` tests pass for: pagination, `429` retry, `412` initial vs expired sync token, Asana error envelope (`401` -> `Unauthorized`), and `cargo clippy ... -- -D warnings` clean.

### Milestone 2: `asana-core` SQLite Cache, `TokenStore` & Optimistic Engine
- Implement SQLite schema (`task_memberships`, `workspace_users`, `app_settings`, indexes, `WAL` + `user_version` migrations), `TokenStore` (`KeyringTokenStore` + `MemoryTokenStore`), `CoreCommand` / `CoreEvent`, per-task optimistic queue + `InverseOp` rollback + echo suppression, `/events` 60s watcher + 24h TTL check + tombstones, and `htmd` HTML->Markdown conversion.
- **Gate:** `cargo test -p asana-core` (using `tempfile` + `MemoryTokenStore` + `wiremock`) passes: multi-homed task membership tests, section order synthesis, optimistic rollback on 4xx, echo suppression, 24h token expiry full-recrawl, deleted/removed tombstone cleanup, and `htmd` snapshots.

### Milestone 3: `asana-app` Shell, Auth, Sidebar & List View
- Implement `AppShell` with `async_channel` event pump, `view_id` stale-event filtering, Auth Gate, Left `Sidebar`, Center `List` view grouped by Section, and graceful shutdown WAL checkpoint.
- **Gate:** `cargo test --workspace` (including `#[gpui_kit::test]` UI state tests for stale `view_id` drop & auth transition) and `cargo build -p asana-app` pass cleanly; `--bench-startup` against a generated 10k-task fixture reports `< 100 ms` release startup and `< 80 MB` RSS.

### Milestone 4: Task Detail Drawer, Subtasks, Quick Add & Command Palette
- Implement Right `Resizable` Task Detail Drawer (title edit, `DatePicker`, Assignee/Section `Select`, `TextView` Markdown + edit toggle, inline subtask creation via `parent_gid`, `Story` feed + composer) and `Cmd/Ctrl + K` `Command` palette backed by `nucleo-matcher`.
- **Gate:** `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass; optimistic task edits, subtask creation, and comment posting reconcile with mocked/live API and persist across app restarts.

### Milestone 5: Kanban Board View & Release Polish
- Implement List / Board view toggle in Center Pane with horizontal Section columns, task cards, drag-and-drop between columns + keyboard section-picker menu, window focus pause/resume for `/events`, and `gpui-kit` toast notifications.
- **Gate:** Full CI (`fmt`, `clippy -D warnings`, `test --workspace`), `cargo build --release -p asana-app`, and `--bench-startup` (10k tasks) pass within `< 100 ms` / `< 80 MB` targets.