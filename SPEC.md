> **Superseded.** This is the original draft spec, kept for history. The authoritative design document is [SPEC3.md](SPEC3.md); do not implement from this file.
# Project Specification: `asana-rs` (Native Rust Asana Client with GPUI)

## 1. Objective & Non-Negotiables
Build a fast, lightweight, native desktop Asana client in Rust using **GPUI (`gpui-kit`)**, **SQLite (`rusqlite`)**, and **Tokio (`reqwest`)**, strictly avoiding Electron/WebView bloat.

### Target Performance & Resource Budget
- **Cold startup:** < 100 ms (render cached SQLite state immediately; sync in background).
- **Memory footprint:** < 80 MB RAM in normal usage.
- **Single native binary:** No bundled browser, no Node/JS runtime.

### Hard Guardrails for the Coding Agent
1. **Single GPUI Dependency (`gpui-kit`):**
   - Depend ONLY on `gpui-kit` in `crates/asana-app/Cargo.toml`. **Do NOT add `gpui` or `gpui-component` separately**, as `gpui-kit` pins the exact matching GPUI snapshot and re-exports `gpui_kit::*`, `gpui_kit::component::*`, `gpui_kit::base::*`, and `gpui_kit::assets::Assets`.
2. **Never Invent `gpui-kit` APIs:**
   - Do NOT guess GPUI or `gpui-component` method signatures from memory or old Zed examples.
   - Before implementing a widget (`Sidebar`, `DataTable`, `DatePicker`, `Select`, `Input`, `Dialog`, `TextView`, `Resizable`), inspect either:
     - `https://gpui-kit.com/llms.txt` and `https://gpui-kit.com/component/{name}.md` (if network tools are available), OR
     - the actual downloaded crate source in `$CARGO_HOME/registry/src/.../gpui-component-*`.
3. **Never Block the UI Thread:**
   - All HTTP calls (`reqwest`) and SQLite writes must run on a background `tokio` runtime thread.
   - Because `reqwest` requires a Tokio reactor and GPUI uses its own executor, **bridge them via `async_channel`** (`cx.spawn` listening on an `async_channel::Receiver<CoreEvent>`). Never call `reqwest` directly inside a GPUI `cx.spawn` task unless wrapped with a Tokio handle/runtime.
4. **Stable `ElementId`s:**
   - Any repeated list/board/sidebar item MUST use an `ElementId` derived from the Asana `gid` (e.g., `ElementId::Name(format!("task-{}", task.gid).into())`), never a vector index.
5. **Verify Every Milestone:**
   - Run `cargo check --workspace`, `cargo test --workspace`, and `cargo clippy --workspace` before advancing to the next milestone.

---

## 2. Reference Inputs & Tech Stack

### API Specification
- **Asana OpenAPI 3.0 Spec:** `https://raw.githubusercontent.com/Asana/openapi/master/defs/asana_oas.yaml`
- Download and store a local copy at `specs/asana_oas.yaml` (do not re-download during `build.rs`).

### Workspace Crates & Dependencies
Use a 3-crate Cargo workspace (`edition = "2024"` or `"2021"`, `resolver = "2"`):

```text
asana-rs/
├── Cargo.toml
├── specs/
│   └── asana_oas.yaml
└── crates/
    ├── asana-api/      # OpenAPI generated models + ergonomic reqwest AsanaClient
    ├── asana-core/     # SQLite cache, keyring auth, optimistic queue, Tokio sync engine
    └── asana-app/      # GPUI desktop UI (gpui-kit)
```

Recommended dependencies:
- **UI (`asana-app`):** `gpui-kit` (default features: `component`, `assets`), `async-channel`, `fuzzy-matcher` (or `nucleo-matcher`), `htmd` (or `html2md` for `html_notes` -> Markdown).
- **Core (`asana-core`):** `tokio` (`rt-multi-thread`, `sync`, `time`, `macros`), `rusqlite` (`bundled`), `keyring`, `async-channel`, `serde`, `serde_json`, `thiserror`, `tracing`.
- **API (`asana-api`):** `reqwest` (`json`, `rustls-tls`), `serde`, `serde_json`, `thiserror`, `tokio` (`time`).

---

## 3. Architecture & Module Specifications

### Module 1: `crates/asana-api`
1. **OpenAPI Generation (Checked-In, Not `build.rs`):**
   - Prefer `openapi-to-rust` CLI (`cargo install --locked openapi-to-rust`) against `specs/asana_oas.yaml` outputting into `crates/asana-api/src/generated/`.
   - **Pragmatic Fallback Rule:** Asana's full OAS file is massive. If full-spec codegen produces excessive compile bloat (>400 models) or uncompilable `anyOf` edge cases, extract/trim `specs/asana_oas.yaml` to the MVP endpoints & schemas—or use `openapi-to-rust` / `typify` on the trimmed subset—covering:
     - `User` (`/users/me`, `/workspaces/{workspace_gid}/users`)
     - `Workspace` (`/workspaces`)
     - `Project` (`/workspaces/{workspace_gid}/projects`, `/projects/{project_gid}`)
     - `Section` (`/projects/{project_gid}/sections`, `/sections/{section_gid}/addTask`)
     - `Task` (`/projects/{project_gid}/tasks`, `/user_task_lists/{user_task_list_gid}/tasks`, `/users/{user_gid}/user_task_list`, `/tasks/{task_gid}`, `/tasks`, `/tasks/{task_gid}/subtasks`)
     - `Story` (`/tasks/{task_gid}/stories`)
     - `Event` (`/events`)
2. **Ergonomic `AsanaClient` Wrapper (`crates/asana-api/src/client.rs`):**
   - Auth header: `Authorization: Bearer <PAT>`.
   - **Envelope & Cursor Pagination:** Automatically unwrap `{ "data": T, "next_page": Option<NextPage> }` and provide `get_paginated<T>(...) -> Result<Vec<T>>`.
   - **`opt_fields` Presets (Critical for Asana performance):**
     - `TASK_LIST_FIELDS`: `"gid,name,completed,due_on,due_at,assignee.gid,assignee.name,memberships.section.gid,memberships.section.name,num_subtasks,modified_at"`
     - `TASK_DETAIL_FIELDS`: `"gid,name,completed,notes,html_notes,due_on,due_at,assignee.gid,assignee.name,projects.gid,projects.name,memberships.section.gid,memberships.section.name,tags.gid,tags.name,parent.gid,parent.name,modified_at"`
   - **Rate-Limit Handling:** On HTTP `429`, read the `Retry-After` header (default 1s exponential backoff, max 3 retries).
   - **Delta Sync:** Support `GET /events?resource={gid}&sync={token}`, handling HTTP `412 Precondition Failed` (expired sync token) by returning a typed `SyncError::TokenExpired(new_token)` so `asana-core` performs a clean resync.

### Module 2: `crates/asana-core`
1. **SQLite Schema (`crates/asana-core/src/db.rs`):**
   - Store local state in the OS app data dir (`asana_cache.db`) with WAL mode enabled (`PRAGMA journal_mode=WAL;`).
   - Tables:
     - `workspaces (gid TEXT PRIMARY KEY, name TEXT NOT NULL, is_organization INTEGER)`
     - `users (gid TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT, workspace_gid TEXT)`
     - `projects (gid TEXT PRIMARY KEY, workspace_gid TEXT NOT NULL, name TEXT NOT NULL, color TEXT, archived INTEGER, favorite INTEGER)`
     - `sections (gid TEXT PRIMARY KEY, project_gid TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL)`
     - `tasks (gid TEXT PRIMARY KEY, project_gid TEXT, section_gid TEXT, parent_gid TEXT, name TEXT NOT NULL, completed INTEGER NOT NULL, due_on TEXT, assignee_gid TEXT, assignee_name TEXT, notes TEXT, html_notes TEXT, num_subtasks INTEGER DEFAULT 0, modified_at TEXT, raw_json TEXT)`
     - `stories (gid TEXT PRIMARY KEY, task_gid TEXT NOT NULL, created_by_name TEXT, text TEXT, resource_subtype TEXT, created_at TEXT)`
     - `sync_tokens (resource_gid TEXT PRIMARY KEY, token TEXT NOT NULL, updated_at TEXT NOT NULL)`
2. **Auth Storage:**
   - Store the Personal Access Token (PAT) in OS keychain via `keyring` (service: `"asana-rs"`, user: `"pat"`). Provide fallback clear-text dev override only if `ASANA_PAT` env var is set.
3. **Engine & UI Bridge (`crates/asana-core/src/engine.rs`):**
   - Spawn a dedicated OS thread running a `tokio::runtime::Runtime`.
   - Communication:
     - UI -> Core: `tokio::sync::mpsc::UnboundedSender<CoreCommand>`
     - Core -> UI: `async_channel::Sender<CoreEvent>`
   - `CoreCommand`:
     - `Init` (load from SQLite immediately -> emit `SnapshotLoaded`, then verify auth & sync workspaces/projects)
     - `SavePat(String)`
     - `SelectProject(String)` (emit cached sections/tasks immediately, then background sync + `/events` poll)
     - `SelectMyTasks { workspace_gid: String }`
     - `SelectTask(String)` (emit cached task/subtasks/stories, then fetch `TASK_DETAIL_FIELDS` + stories)
     - `ToggleTaskComplete { gid: String, completed: bool }` (**Optimistic**: update SQLite + emit `TaskUpdated` immediately -> `PATCH /tasks/{gid}` -> rollback & emit `ToastError` on failure)
     - `CreateTask { project_gid: Option<String>, section_gid: Option<String>, name: String, due_on: Option<String> }`
     - `UpdateTask { gid: String, name: Option<String>, notes: Option<String>, due_on: Option<Option<String>>, assignee_gid: Option<Option<String>> }`
     - `MoveTaskToSection { task_gid: String, section_gid: String }` (**Optimistic** -> `POST /sections/{section_gid}/addTask`)
     - `AddComment { task_gid: String, text: String }`
     - `SearchCached(String)`

### Module 3: `crates/asana-app` (`gpui-kit`)
1. **Application Entry Point (`main.rs`):**
   Use the exact `gpui-kit` initialization sequence:
   ```rust
   use gpui_kit::*;

   fn main() {
       gpui_kit::application()
           .with_assets(gpui_kit::assets::Assets)
           .run(move |cx| {
               gpui_kit::init(cx);
               gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                   cx.new(|cx| AppShell::new(window, cx))
               })
               .expect("Failed to open window");
           });
   }
   ```
   *(Verify exact `open_window` closure args against `gpui_kit` source if compiler indicates a signature difference.)*
2. **Core Event Pump:**
   - Inside `AppShell::new`, spawn a GPUI async task (`cx.spawn(async move |this, cx| { ... })`) looping on `event_rx.recv().await`, updating `AppShell` state via `this.update(cx, |shell, cx| { ...; cx.notify(); })`.
3. **UI Views & Component Mapping:**
   - **Onboarding / Auth Gate:** Shown if no PAT is found. Uses `Input` + `Button::new("connect").primary()` to submit PAT, displays loading spinner while calling `GET /users/me`.
   - **3-Pane Workspace Shell:**
     - **Left Sidebar (`Sidebar`):**
       - Workspace selector (`Select` or dropdown).
       - "My Tasks" item.
       - Projects list (grouped/starred), clicking dispatches `CoreCommand::SelectProject`.
       - Sync status indicator & manual refresh button.
     - **Center Main Pane:**
       - Header: Active Project/View title, **List / Board** view toggle, "+ Add Task" quick button, Search/Command Palette trigger (`Cmd/Ctrl+K`).
       - **List View (MVP):** Sections as collapsible groups + virtualized rows (`List` / `VirtualList` or `DataTable`). Each row shows: completion `Checkbox`, Task Title, Due Date badge (red if overdue), Assignee pill, Subtask count.
       - **Board View (Milestone 4):** Horizontal scrollable columns (one per Section) with task cards and quick "Move to Section" menu + drag-and-drop.
     - **Right Slide-Over / Split Detail Drawer (`Resizable` or conditional right panel):**
       - Shown when a task is selected; closeable with `Esc` or `X`.
       - Editable Task Title (`Input`), Completion toggle button, Assignee selector, `DatePicker` for `due_on`, Section selector (`Select`).
       - Description: Convert `html_notes` to Markdown via `htmd` (fallback to `notes`), render cleanly with `gpui-kit`'s Markdown/TextView component, plus an "Edit" mode switching to a multiline `Input` / `TextArea`.
       - Subtasks section (list + inline quick-add).
       - Comments (`Story`) feed + comment composer.
   - **Command Palette (`Cmd/Ctrl + K`):**
     - Modal overlay (`Dialog` or custom centered overlay with `FocusHandle` + `Esc` to dismiss).
     - Instant fuzzy search (`fuzzy-matcher` / `nucleo-matcher`) over all cached SQLite tasks & projects, plus quick actions (`New Task`, `Sync Now`, `Toggle List/Board`).

---

## 4. Phased Implementation Plan & Acceptance Gates

Execute strictly in order. Do not start the next milestone until the current milestone's checks pass.

### Milestone 1: Workspace Bootstrap & `asana-api`
- Create Cargo workspace, download `specs/asana_oas.yaml`.
- Generate models (`openapi-to-rust`) into `crates/asana-api/src/generated/` (or trimmed schema subset if needed) and implement `AsanaClient` with PAT auth, `opt_fields`, pagination, and `429` retry.
- **Verification:**
  - `cargo check --workspace` passes.
  - Unit tests in `asana-api` verify JSON deserialization of sample Asana `{ "data": ..., "next_page": ... }` payloads and `429` retry behavior (using mocked responses).

### Milestone 2: `asana-core` SQLite Cache & Tokio Engine
- Implement SQLite migrations/tables, `keyring` token storage, `CoreCommand`/`CoreEvent` channels, and optimistic mutation logic.
- Implement `html_notes` -> Markdown conversion helper and unit test it against Asana HTML snippets (`<body><strong>...</strong><ul><li>...</li></ul></body>`).
- **Verification:**
  - `cargo test -p asana-core` passes (CRUD cache tests, optimistic rollback test, `/events` `412` token reset test).

### Milestone 3: `asana-app` Shell, Auth, Sidebar & List View
- Wire `gpui-kit` `AppShell` with `async_channel` event loop.
- Implement PAT Auth modal, Left Sidebar (Workspaces, My Tasks, Projects), and Center List View grouped by Section with completion checkbox toggling.
- **Verification:**
  - `cargo build -p asana-app` succeeds cleanly with zero warnings/errors.
  - Launching the app opens the window cleanly, loads cached SQLite data (or PAT prompt if empty), and passes basic GPUI state tests (`#[gpui_kit::test]` if applicable).

### Milestone 4: Task Detail Drawer, Quick Add & Command Palette
- Implement Right Task Detail Drawer (title edit, `DatePicker`, Section move, Markdown `html_notes` viewer/editor, subtasks, comments).
- Implement `Cmd/Ctrl + K` Command Palette + Quick Add Task modal.
- **Verification:**
  - `cargo clippy --workspace` and `cargo test --workspace` pass.
  - All task mutations update UI optimistically and persist in SQLite.

### Milestone 5: Kanban Board View & Polish
- Implement List / Board toggle in Center Pane with horizontal Section columns, task cards, and section movement (drag-and-drop or section picker).
- Add keyboard shortcuts (`Cmd/Ctrl+K` palette, `Esc` close drawer/modal, `N` new task when unfocused from inputs) and error/sync toast notifications via `gpui-kit` `WindowExt` notifications.
- **Verification:**
  - Full `cargo test --workspace && cargo build --release -p asana-app` succeeds cleanly.