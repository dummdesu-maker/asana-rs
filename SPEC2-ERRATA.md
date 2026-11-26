> **Historical.** This is the review that produced SPEC3 and is kept for provenance. [SPEC4.md](SPEC4.md) is authoritative; [SPEC-AUDIT.md](SPEC-AUDIT.md) is the conformance record for SPEC3.
# SPEC2 Errata — 21 required edits

Applies to [SPEC2.md](SPEC2.md). Items are ordered by spec location; each gives a short **anchor** (the text to find) and **replacement** text. API facts are verified against the Asana OAS (the pinned `asana_oas.yaml`) and gpui-kit 0.11.0 docs.

| # | Severity | Area | Spec lines |
|---|----------|------|-----------|
| E1 | **blocker** | `data` envelope + My Tasks move | 106-108 |
| E2 | **blocker** | 412 contract, `has_more`, event resource types | 92-96 |
| E3 | **blocker** | 401 vs 403 | 86-87, 242 |
| E4 | **blocker** | POST retry / idempotency | 100, 240 |
| E5 | major | `tags` requested, nowhere stored | 105 |
| E6 | major | `projects.favorite` unpopulatable | 129 |
| E7 | **blocker** | crash consistency / `raw_json` | 132, 238-242 |
| E8 | major | temp-gid resolution event | 229-231 |
| E9 | major | FIFO queue cascade-on-failure | 239 |
| E10 | major | echo-suppression TTL | 243 |
| E11 | **blocker** | events policy (drain, undeleted, My Tasks) | 245-251 |
| E12 | **blocker** | payload structs undefined | after 236 |
| E13 | minor | detail-drawer staleness | 223 |
| E14 | major | Board DnD has no doc pointer | 300 |
| E15 | major | `due_on`/`due_at` precedence; `CreateTask` fields | 171-185 |
| E16 | minor | `searchable_tasks` scope | 208 |
| E17 | **blocker** | Rust 1.85 pin too old | 37 |
| E18 | minor | keyring note | 63 |
| E19 | major | CI matrix + Linux deps | 42, 316 |
| E20 | major | missing deps, fixture, RSS, test clock | 7-8, 46-70, 265, 319 |
| E21 | major | milestone gate wording | 318-323 |

---

## E1 — `data` envelope and the My Tasks section move

**Anchor** (lines 106-108): the "Cross-Project Section Moves" bullet.

**Problem:** every Asana write body is wrapped in a `data` object; the current text sends bare fields (HTTP 400). Also user task lists have no sections, so the `is_user_task_list` branch cannot work.

**Replacement:**

```markdown
   - **Cross-Project Section Moves (`move_task_to_section`):**
     - All Asana write bodies use the `{"data": { ... }}` envelope. Send `{"data": {"task": task_gid}}` and `{"data": {"project": target_project_gid, "section": target_section_gid}}` — never the bare field object.
     - If the task is **not** yet in `target_project_gid`: `POST /tasks/{task_gid}/addProject` with `{"data": {"project": target_project_gid, "section": target_section_gid}}`.
     - If it is already in the project: `POST /sections/{target_section_gid}/addTask` with `{"data": {"task": task_gid}}`. This removes the task from other sections of that project and inserts at the **top** of the section unless `insert_before` / `insert_after` is supplied.
     - **User task lists have no sections.** Reject `move_task_to_section` for a My Tasks container with `ApiError::InvalidRequest`; a task must be added to a project before it can be placed in a section.
```

---

## E2 — 412 contract, `has_more`, and event resource types

**Anchor** (lines 92-96): the `SyncError` bullet list.

**Problem:** the text is correct about the fresh token (verified against the OAS), but these are missing: the 100-event `has_more` cap, the fact that `resource` cannot be a user task list, and a coherent single client signature. It also conflicts with the E21 gate wording (`SyncError::InitialSync` does not exist in this contract).

**Replacement:**

```markdown
   - **412 Sync Token Contract (`SyncError`):**
     - Asana returns HTTP **412** on the **initial** `/events?resource={gid}` call (no `sync` param) and when a `sync` token is invalid/expired. Both response bodies carry a top-level `"sync"` token plus an `"errors"` array.
     - Single entry point: `get_events(resource_gid, sync_token: Option<&str>) -> Result<EventsPage, ApiError>` where `EventsPage { events: Vec<Event>, sync: String, has_more: bool }`.
     - A 412 maps to `ApiError::Sync(SyncError::TokenExpired { fresh_token: String })`; a 412 body without `sync` is `ApiError::Malformed` and forces a full recrawl. There is **no** `InitialSync` variant: the first call is an ordinary 412.
     - `resource` may be a **task, project, or goal** — never a user task list.
     - A single sync token covers at most **100 events**; `has_more == true` means the caller must call `get_events` again with the returned `sync` and append pages.
```

---

## E3 — Split 401 from 403

**Anchor** (lines 86-87): `ApiError::Unauthorized (HTTP 401/403)`; also line 242 ("If `ApiError::Unauthorized`, clears `TokenStore`").

**Problem:** 403 is normally per-resource permission denial (guest access, archived project). Clearing the PAT and bouncing to the auth gate on every inaccessible project is a user-visible bug.

**Replacement (lines 86-87):**

```markdown
     - `ApiError::Unauthorized` (HTTP **401** only) — core clears `TokenStore` and emits `CoreEvent::AuthRequired`.
     - `ApiError::Forbidden { message }` (HTTP **403**) — toast only; **never** clear the PAT. The user may simply lack access to that project.
     - `ApiError::NotFound` (HTTP 404)
```

**And change line 242** to end with: "...If `ApiError::Unauthorized` (401), clears `TokenStore` and emits `CoreEvent::AuthRequired`; on `Forbidden` (403) only toast."

---

## E4 — Retry policy must be method-aware

**Anchor** (lines 97-100, plus line 240 "retrying transient `429`/5xx per client policy").

**Problem:** retrying a timed-out `POST /tasks` creates duplicate tasks. The spec says "retrying transient 429/5xx" without distinguishing methods.

**Insert after line 100:**

```markdown
     - **Retry policy by method:** `429` is retryable for every method (the request was rejected, not processed). `5xx`/timeout is retryable **only** for idempotent methods (`GET`, `PATCH`, `PUT`, `DELETE`). **Never** retry `POST` on `5xx`/timeout — surface `ApiError::Transport` to core so the optimistic layer rolls back and offers a manual retry.
```

---

## E5 — `tags` are requested but have nowhere to live

**Anchor** (line 105): `TASK_DETAIL_FIELDS` contains `tags.gid,tags.name`.

**Problem:** there is no `tags` / `task_tags` table anywhere in §3 Module 2. With `raw_json` gone (see E7), tag data is silently discarded on every fetch.

**Fix (pick one):** drop `tags.gid,tags.name,` from `TASK_DETAIL_FIELDS` for v1 and note "tags deferred to v2", **or** add

```sql
tags (gid TEXT PRIMARY KEY, name TEXT NOT NULL, color TEXT)
task_tags (task_gid TEXT NOT NULL, tag_gid TEXT NOT NULL, PRIMARY KEY (task_gid, tag_gid))
```

Recommended: **drop for v1** (nothing in the UI renders tags).

---

## E6 — `projects.favorite` cannot be populated

**Anchor** (line 129): the `projects` table definition including `favorite INTEGER NOT NULL DEFAULT 0`.

**Problem:** verified — the OAS `Project` schema has **no** `favorite` field. Favorites are a separate resource absent from the endpoint list, so the column is always `0` and any "starred" grouping is dead.

**Replacement:** drop `favorite` from the `projects` table for v1 (keep `archived`), and remove "starred" language from §3 Module 3. Re-add only alongside a favorites endpoint in a later milestone.

---

## E7 — Crash consistency: persist the inverse op or keep `raw_json`

**Anchor** (line 132, `tasks` schema; lines 238-242, optimistic model).

**Problem:** `InverseOp` is in-memory only, while `sync_pending` is persisted. A crash mid-mutation leaves rows marked pending with optimistic values and no way to restore them — and `raw_json` (SPEC1's escape hatch) was removed. The UI then renders a lie forever.

**Replacement for line 132** (add `raw_json`):

```sql
tasks (gid TEXT PRIMARY KEY, parent_gid TEXT, name TEXT NOT NULL, completed INTEGER NOT NULL,
       due_on TEXT, due_at TEXT, assignee_gid TEXT, assignee_name TEXT, notes TEXT,
       html_notes TEXT, notes_md TEXT, num_subtasks INTEGER NOT NULL DEFAULT 0,
       modified_at TEXT, sync_pending INTEGER NOT NULL DEFAULT 0, raw_json TEXT)
```

**Add after line 242:**

```markdown
   - **Crash Consistency (required):** `InverseOp` must survive process death. Keep the last authoritative server payload in `tasks.raw_json`, and on `Init` — before emitting `SnapshotLoaded` — reset every row with `sync_pending = 1` from `raw_json` and re-fetch those GIDs from the API. (Optional hardening: a `pending_mutations (id INTEGER PRIMARY KEY, task_gid TEXT NOT NULL, op_json TEXT NOT NULL, created_at INTEGER NOT NULL)` table for audit/replay.) Without this, an optimistic value can outlive the process that could roll it back.
```

---

## E8 — Tell the UI when a temp gid becomes a real gid

**Anchor** (lines 229-231, `TaskCreated { ... temp_gid }` / `StoryAdded { ... temp_gid }`).

**Problem:** core swaps `temp:<uuid>` for the server gid in SQLite (line 241) but never tells the UI, so any selection, palette entry, or drawer keyed on the temp id dangles.

**Add to `CoreEvent`:**

```rust
       TempIdReplaced { temp_gid: String, gid: String },
```

**Add note under the enum (line 236):** "Core replaces the temp primary key in SQLite first, then emits `TempIdReplaced { temp_gid, gid }`; the UI re-keys its selection, drawer, and search index before applying any later event for that task."

---

## E9 — Per-task FIFO needs a cascade-on-failure rule

**Anchor** (line 239): "Maintain an in-memory per-task FIFO queue ..."

**Problem:** if `CreateTask` fails and its temp row is removed by the inverse op, queued `UpdateTask` / `AddComment` ops for that temp gid will execute against nothing.

**Append to the same bullet:**

```text
     On the first failure for a `task_gid` (or for a `temp:<uuid>`), drop every queued op for that key instead of executing it; if a later op depends on a different failed entity (e.g. a failed `MoveTaskToSection` followed by a section-scoped update), rebase it onto the restored state or drop it and toast.
```

---

## E10 — Echo-suppression TTL is shorter than the poll interval

**Anchor** (line 243): "`recent_mutations: HashMap<String, Instant>` (30s TTL) ..."

**Problem:** mutations are suppressed for 30 s but events are polled every 60 s, so a self-generated event routinely arrives after the TTL and causes duplicate churn.

**Replacement:**

```markdown
   - **Echo Suppression:** keep `recent_mutations: HashMap<String, MutationStamp>` with `MutationStamp { server_modified_at: String, container_gid: String }`. An entry is cleared **when a successful /events poll for that container returns a sync token created after the mutation** — not on a wall-clock TTL (a 30 s TTL is shorter than the 60 s poll interval and leaks duplicates). For each delivered event GID, refetch it and drop the update when the fetched `modified_at <= recent_mutations[gid].server_modified_at`.
```

---

## E11 — Events policy: drain, undeleted/added, type filter, My Tasks fallback

**Anchor** (lines 245-251): the whole "events Delta Sync Policy" section.

**Replacement:**

```markdown
5. **Delta Sync Policy (`/events` + My Tasks fallback):**
   - Only **one** background watcher runs at a time, scoped to the currently selected container.
   - **Project containers:** watch `resource={project_gid}` via `/events`.
   - **My Tasks (user task lists) are not event-capable** — `resource` must be a task, project, or goal. For a user task list, run a **60 s periodic re-fetch** of `GET /user_task_lists/{gid}/tasks` with `TASK_LIST_FIELDS`, diff by `modified_at`, and skip the sync-token machinery entirely for that view.
   - **Interval:** poll every **60 s** (±10% jitter). Pause while `window_focused == false`; on refocus, poll immediately if >= 60 s elapsed.
   - **Has-more drain:** each tick loops `get_events` while `has_more == true` (append, carry `sync`), capped at 10 pages per tick so one burst cannot starve the token bucket.
   - **24h Expiry Pre-Check:** before calling `/events`, if `now - sync_tokens.updated_at >= 23.5 h` (or on `TokenExpired`), perform a full container recrawl and store the fresh token.
   - **Event triage:** filter on `event.resource.resource_type` (`task`, `story`, `section`, `project`) and on `event.parent`; ignore types not cached locally. A project subscription bubbles up task/subtask/story events.
   - **Actions:**
     - `deleted` -> delete from `tasks`, `task_memberships`, `stories`.
     - `removed` for the watched container -> delete only that `task_memberships` row.
     - `undeleted` -> re-insert by refetching the GID.
     - `added` / `changed` -> refetch.
   - **Refetch-and-merge:** if <= 20 task GIDs changed, refetch each with `TASK_DETAIL_FIELDS`; if > 20, or any `section` changed, do a paginated container refresh (`limit=100`).
```

---

## E12 — Define the payload structs

**Anchor:** after line 236 (the `CoreEvent` code block) — nothing currently defines the types the events carry.

**Problem:** same class of gap as the original missing `CoreEvent`, one level deeper. The agent will invent `TaskListItem` etc., and the UI's overdue badge depends on fields nobody specified.

**Add a new numbered item in §3 Module 2:**

```rust
// protocol.rs — payloads (all Serialize/Clone/Debug)
pub struct WorkspaceSummary { pub gid: String, pub name: String, pub is_organization: bool }
pub struct UserSummary      { pub gid: String, pub name: String, pub email: Option<String> }
pub struct ProjectSummary   { pub gid: String, pub name: String, pub color: Option<String>, pub archived: bool }
pub struct SectionSummary   { pub gid: String, pub name: String, pub position: i64 }
pub struct TaskListItem {
    pub gid: String, pub name: String, pub completed: bool,
    pub due_on: Option<String>, pub due_at: Option<String>,
    pub overdue: bool,                      // computed in core (see Timezone & Overdue Rules)
    pub assignee_name: Option<String>, pub num_subtasks: i64,
    pub section_gid: Option<String>, pub position: i64,
    pub modified_at: Option<String>, pub sync_pending: bool,
}
pub struct TaskDetail {
    pub gid: String, pub name: String, pub completed: bool,
    pub notes_md: String, pub due_on: Option<String>, pub due_at: Option<String>,
    pub overdue: bool, pub parent_gid: Option<String>,
    pub assignee: Option<UserSummary>, pub projects: Vec<ProjectRef>,
    pub section_gid: Option<String>, pub modified_at: Option<String>, pub sync_pending: bool,
}
pub struct ProjectRef    { pub gid: String, pub name: String }
pub struct StoryItem     { pub gid: String, pub created_by_name: Option<String>,
                           pub text_md: String, pub resource_subtype: String,
                           pub created_at: Option<String>, pub sync_pending: bool }
pub struct SearchTaskEntry { pub gid: String, pub name: String,
                             pub project_name: Option<String>, pub completed: bool }
pub enum ViewMode { List, Board }
pub enum ToastLevel { Info, Success, Warning, Error }
```

Also state: "**`overdue` is computed in core and carried on the wire** — the UI must not re-derive it (it has no timezone context)."

---

## E13 — Stale detail-drawer guard

**Anchor** (line 223): `TaskDetailLoaded { task, subtasks, stories }`.

**Problem:** rapid A->B task selection can land A's detail over B's drawer.

**Add:** `TaskDetailLoaded { requested_gid: String, task, subtasks, stories }` plus a note: "UI drops the event when `requested_gid != selected_task_gid`."

---

## E14 — Board drag-and-drop needs a doc pointer

**Anchor** (line 300): "**plus both** drag-and-drop card transfer between columns **and** a section-picker fallback menu".

**Problem:** guardrail 2's widget list covers none of GPUI's drag/drop API, so the agent will guess `on_drag` / `on_drop` — exactly the failure the guardrail exists to prevent. This is the riskiest UI item in the plan.

**Add to the same bullet:** "Before writing DnD, inspect the drag/drop API in the pinned `gpui-kit` / `gpui-pre` source. If it cannot be made reliable within the milestone budget, the **section-picker menu is the acceptance criterion** and DnD is best-effort polish."

---

## E15 — `due_on` / `due_at` precedence and `CreateTask` fields

**Anchor** (lines 171-185).

**Fix 1** — replace the two `due_*` fields in `UpdateTask` with one unambiguous variant:

```rust
           due: Option<DueUpdate>,   // None = leave unchanged
           // pub enum DueUpdate { Date(String), DateTime(String), Clear }
```

Note: "Asana treats `due_on` and `due_at` as mutually exclusive — setting one clears the other; `Clear` nulls both. Never send both."

**Fix 2** — extend `CreateTask`:

```rust
       CreateTask {
           container_gid: Option<String>, section_gid: Option<String>,
           parent_gid: Option<String>, name: String,
           notes: Option<String>, due: Option<DueUpdate>, assignee_gid: Option<String>,
       },
```

---

## E16 — `searchable_tasks` scope

**Anchor** (line 208, `SnapshotLoaded` field).

**Problem:** unclear whether it holds the current container's tasks or all cached tasks; the palette's correctness depends on it, and a workspace switch must resend it.

**Add note under the enum:** "`searchable_tasks` carries **all cached tasks** for the active workspace (not just the current container), so the palette can find tasks the user is not looking at; it is resent on `SnapshotLoaded` (workspace switch or `Init`) and maintained incrementally by `TaskCreated` / `TaskUpdated` / `TaskDeleted` / `TempIdReplaced`."

---

## E17 — The Rust 1.85 pin is probably too old

**Anchor** (line 37): `channel = "1.85.0"` (minimum required for Rust Edition 2024).

**Problem:** 1.85 is edition 2024's floor (Feb 2025), but `gpui-kit` 0.11.0 shipped Nov 2026 on a pinned `gpui-pre` 0.3.x snapshot. Pinning the floor is likely below the UI dependency's MSRV.

**Replacement:**

```markdown
- `rust-toolchain.toml`: pin the **current stable at implementation time** (not edition 2024's floor). Verify against `gpui-kit =0.11.0`'s actual MSRV before writing code (`cargo add gpui-kit@=0.11.0 --dry-run`, `cargo metadata`, or the crate's `rust-version`), and record the verified version in the README. `1.85` is only a lower bound.
```

---

## E18 — keyring note is unverified

**Anchor** (line 63): the parenthetical "without explicit store features, `keyring` v3 silently falls back to an in-memory no-op store".

**Replacement of the parenthetical:**

```markdown
(`keyring` 3.6.3 exposes exactly these feature names. Verify the "no store selected" behaviour against the 3.6.3 docs — v3 generally *errors* rather than silently no-oping, and an error is the safer default. Note `keyring` is now at 4.2.0 with a different feature set; pinning 3.6.3 is deliberate. `MemoryTokenStore` keeps CI off DBus/Keychain regardless.)
```

---

## E19 — CI cannot actually run as specified

**Anchor** (line 42 `.github/workflows/ci.yml`; line 316).

**Problem:** no OS matrix, and GPUI on Linux needs system libraries that a bare `ubuntu-latest` lacks.

**Add after line 316:**

```markdown
  - CI matrix: `windows-latest` + `ubuntu-latest` (macOS optional). On Ubuntu, install GPUI build deps first (`libxkbcommon-dev libwayland-dev libx11-dev libxcb1-dev libfontconfig1-dev libvulkan-dev libegl1-mesa-dev libssl-dev pkg-config python3`) and cache via `Swatinem/rust-cache@v2`. If GPUI linking is unstable on Linux runners, keep `asana-api` + `asana-core` on both OSes and run `asana-app` checks on Windows only — say which.
```

---

## E20 — Missing deps, fixtures, and test clock

**Anchor** (lines 7-8, 46-70, 265, 319).

**Add:**

```markdown
- `asana-core` also needs **`uuid`** (`temp:<uuid>` identifiers) — currently unlisted.
- `asana-app` dev-deps also need **`sysinfo`** (or `memory-stats`) to assert the < 80 MB RSS budget.
- `scripts/gen_fixture.py` (deterministic) generates the 10k-task SQLite fixture used by `--bench-startup` and by the M3/M5 gates; commit the generator, not the DB.
- 429-retry tests must not sleep: use `tokio::time::pause()` / `advance()` (or an injectable backoff) so a `Retry-After: 30` mock does not add minutes to CI.
- `--bench-startup`: verify `gpui-kit` 0.11.0 exposes a next-frame hook for "first painted frame"; if not, define the measurement as "first draw pass that renders task rows" via a marker in the app's `Render` impl, and document it.
```

---

## E21 — Milestone gate wording

**Anchor** (lines 318-323).

- **Line 318:** replace "typed `ApiError`, `SyncError::{InitialSync, TokenExpired}`" with "typed `ApiError`, `SyncError::TokenExpired { fresh_token }`".
- **Line 319:** replace the test list with:

```text
  wiremock tests pass for: pagination (`limit=100`), 429 retry with `Retry-After` (paused clock), 412 with fresh `sync` token (both initial call and expired token), `has_more` page draining, `401 -> Unauthorized` vs `403 -> Forbidden` (no PAT clear), `POST` not retried on 5xx, `data`-enveloped addProject/addTask bodies, and `cargo clippy --workspace --all-targets -- -D warnings` clean.
```

- **Lines 322-323 (M2 gate):** add "crash-recovery test (kill mid-mutation -> `Init` restores from `raw_json`/`pending_mutations`)", "My Tasks fallback refresh (no `/events`)", and "temp->real gid replacement event".

---

## Apply order

1. **E1-E4** (API correctness) — these change client signatures, so before any code.
2. **E11, E7, E12** (sync policy, crash recovery, payload types) — before M2.
3. **E5, E6, E15, E8, E9, E10, E13** (data-model / UX consistency) — before M3.
4. **E17, E18, E19, E20** (build & toolchain) — before M1 CI lands.
5. **E14, E16, E21** (polish/gates) — last.
