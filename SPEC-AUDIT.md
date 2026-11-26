# SPEC3 & README conformance audit

Audited at `c9865c4` against `SPEC3.md`, `README.md` and `specs/SOURCE.md`.

**Note:** SPEC3 has since been superseded by [SPEC4.md](SPEC4.md), which folds
the S-items below into the revised specification. This document remains the
conformance record for SPEC3 at the audited commit.

Method: every normative line of SPEC3 was mapped to code, tests or a documented
deviation; the README was checked claim by claim; the legacy specs were checked
for status. Gates on this tree: `fmt` clean, `clippy -D warnings` clean,
55 tests green (16 transport, 15 cache/optimistic/sync, 9 engine, 11 shell,
4 palette ranking), `cargo build -p asana-app` succeeds.

Verdicts: **MET** satisfies the requirement - **PARTIAL** implemented but
incomplete - **GAP** missing - **DEVIATION** implemented differently on purpose
or because the spec is wrong.

---

## Verdict summary

| Verdict | Count |
|---------|-------|
| MET | 65 |
| PARTIAL | 22 |
| GAP | 12 |
| DEVIATION | 2 |

Of the gaps, only four are large: the startup budget (1.1), generated types
(3.1), the absent shell affordances (5.2: workspace switcher, "+ Add Task",
collapsible sections, resizable drawer, due time, palette component, quick-add
key) and the release gate (6). The rest are small and enumerated below.

---

## 1. SPEC3 conformance

### 1.1 Objective and guardrails

| Requirement | Verdict | Evidence / note |
|-------------|---------|-----------------|
| Startup < 100 ms from `main()` to the first cached frame, 10k DB, `--bench-startup` | GAP | Measured 589.3 ms (README, pre-redesign). About 546 ms is GPUI/Windows platform work; this needs a metric or stack decision, not a code patch. |
| RSS < 80 MB on 10k tasks | MET | 65.1 MiB in the same run. |
| Single native binary, no browser/Node | MET | No JS runtime in the dependency graph; `asana-app` links one binary. |
| `gpui-kit = "=0.11.0"` with `component`/`assets`, dev `test-support` | MET | Workspace pin and the app dev-dependency. |
| Never invent GPUI/gpui-kit APIs | MET | Every widget used (`Icon`/`IconName`, `Select`, `DatePicker`, `Sidebar`, `v_virtual_list`) was checked against the pinned registry sources. |
| SQLite and HTTP only on the core thread | MET | `asana-core::spawn` owns the connection; the shell only sends `CoreCommand`s. |
| Stable `ElementId`s derived from gids | MET | Rows, cards, columns, sections and stories use gid ids; helper labels carry explicit content ids. |
| PAT never logged; `SecretString`; debug-only env fallback | MET | `auth.rs` redacts Debug/Display; `ASANA_PAT` is `cfg(debug_assertions)`. |
| Optimistic state survives process death | PARTIAL | `recover_pending` restores `raw_json`; the spec's "re-fetch those GIDs" step is missing and there is no kill-mid-mutation test. |
| Every write body wrapped in `data` | MET | Client writes; wiremock tests assert bodies. |
| fmt/clippy/test at every gate | MET | Current tree green. |

### 2. Toolchain, pins and layout

| Requirement | Verdict | Evidence / note |
|-------------|---------|-----------------|
| Pin current stable; record verified version in README | MET | `rust-toolchain.toml` channel stable; README records 1.99.1, matching `rustc -V`. |
| `resolver = "3"`, edition 2024, committed lockfile | MET | Root `Cargo.toml`; `Cargo.lock` tracked. |
| `asana-api` dependencies | MET | reqwest rustls, serde, thiserror, tokio, tracing, wiremock. |
| `asana-core` dependencies | MET | keyring 3.6 with the named features, htmd, directories, chrono, uuid, rusqlite bundled. |
| `asana-app` dependencies | PARTIAL | `nucleo-matcher` is absent (local scorer in `search.rs`); `sysinfo` is a regular dependency because the RSS bench lives in `src`. |

### 3. `crates/asana-api`

| Requirement | Verdict | Evidence / note |
|-------------|---------|-----------------|
| Pinned OAS commit, checksum, attribution | MET | `specs/SOURCE.md`. |
| Generated types checked in under `src/generated/` | GAP | Hand-written `models.rs`; deviation documented in the README. |
| Trimming rule and deterministic trimmer | MET | `scripts/trim_oas.py`; byte-identical output verified locally. |
| `ApiError` variants and mapping | PARTIAL | Mapping matches; `NotFound { message }` carries a payload where the spec shows a unit variant. |
| Parse `{errors:[...]}` on every non-2xx | MET | `parse_errors`; bodies logged. |
| Only 401 clears credentials; 403 never does | MET | `clears_credentials`; tests for both. |
| 412 for initial and expired token, fresh token, no `InitialSync` | MET | Single `get_events`; `SyncError::TokenExpired` only. |
| 412 without a `sync` field is `Malformed` | MET | `parse_sync_error`. |
| `resource` never a user task list | MET | Only projects use `/events`. |
| 100-event cap, `has_more` drained | MET | Client page type plus core drain loop. |
| Semaphore of 4 | MET | `MAX_CONCURRENCY`. |
| 100 req/min, burst 10 | MET | `RateLimiter`. |
| 429 `Retry-After` with jitter, 3 attempts | PARTIAL | Backoff and 3 attempts implemented; no jitter is added. |
| Method-aware retries; POST never retried on 5xx/timeout | MET | `send` gates 5xx/timeout on idempotency; 429 retries all methods. |
| Envelopes, `limit=100`, `next_page` pagination | MET | `get_paginated`; `path` used verbatim with a single-offset repair. |
| `opt_fields` presets exactly as specified | MET | Constants compared character by character. |
| Tags excluded | MET | Absent from presets and schema. |
| `data`-wrapped moves; UTL rejected | MET | `move_task_to_section`; tests. |
| `addProject` for cross-project moves | PARTIAL | Implemented and unit-tested in the client, but the shell always passes the current project, so the branch is unreachable from the app. |
| Spec signature | DEVIATION | Implementation adds a `ContainerKind` parameter so a caller cannot silently move a task inside a user task list. |

### 4. `crates/asana-core`

| Requirement | Verdict | Evidence / note |
|-------------|---------|-----------------|
| One connection, WAL/NORMAL/busy_timeout/FK pragmas | MET | `Db::init`. |
| `PRAGMA user_version` migrations | MET | v1 schema plus v2 `idx_tasks_sync_pending`. |
| Schema tables and relationships | MET | All spec'd tables exist, including the optional `pending_mutations` (currently unused). |
| All listed indexes, including the partial pending index | MET | Present; the partial index arrives in v2. |
| `app_settings` keys | DEVIATION | Code and fixture use `active_container_gid`; the spec text says `last_container_gid`. |
| `TokenStore`, keyring service/user, memory store | MET | `auth.rs`. |
| Command/event/payload definitions | MET | `protocol.rs`; names and fields match the spec. |
| Drop stale `ViewTasksLoaded` and mismatched `TaskDetailLoaded` | MET | `view_id` check plus `pending_detail`; tested. |
| `TempIdReplaced` re-keys selection, drawer and index | MET | Implemented in `apply`; no automated test. |
| `searchable_tasks` covers the workspace and is maintained incrementally | MET | Snapshot plus per-event maintenance; palette test. |
| `DueUpdate::DateTime`, `SyncStateChanged.progress`, `SelectWorkspace` | PARTIAL | Defined but unreachable: no due-time UI, progress is never filled, no workspace switcher. |
| Per-task FIFO so mutations never race | PARTIAL | The queue exists, but the engine awaits each command, so mutations are serialized globally; the FIFO is bookkeeping. |
| Optimistic write, authoritative merge, `TempIdReplaced` | MET | Mutation paths; creates and comments replace temp rows. |
| Failure rolls back, cascades, toasts; 401 clears, 403 does not | MET | `fail_mutation`; tests. |
| Crash consistency: restore from `raw_json` and re-fetch | PARTIAL | Restore implemented; re-fetch missing; no crash test. |
| Echo suppression keyed to poll boundaries | MET | `EchoRegistry`; cleared per successful poll. |
| Single watcher scoped to the selected container | MET | `poll_once`. |
| Project containers via `/events` | MET | `resource={project_gid}`. |
| My Tasks fallback by periodic re-fetch | PARTIAL | Core implements it; the shell no longer exposes the view. |
| 60 s interval with +/-10% jitter | MET | `sync::jittered_interval`; tested. |
| Pause while unfocused; poll on refocus if due | MET | `SetWindowFocused` plus `poll_is_due`; tested. |
| `has_more` drain, 10-page cap | MET | `poll_once`. |
| 23.5 h pre-check and full recrawl on `TokenExpired` | MET | `token_is_stale` plus recrawl; tested. |
| Event triage across task/story/section/project | PARTIAL | Task, story and section handled; `project` resource events ignored. |
| Refetch <=20 tasks, full refresh beyond or on section change | MET | `needs_full_refresh`; tested. |
| `SyncStateChanged { progress }` as pages land | GAP | Every emission sets `progress: None`. |
| `due_on`/`due_at` mutually exclusive; `Clear` nulls both | MET | `DueField::apply`. |
| Overdue rules computed in core | MET | `timeutil::is_overdue_at`; tests. |
| HTML to Markdown in core, unit-tested | MET | `markdown.rs`; one conversion test, not a snapshot suite. |

### 5. `crates/asana-app`

| Requirement | Verdict | Evidence / note |
|-------------|---------|-----------------|
| Window title "Asana", 1280x800, min 900x600, icon | PARTIAL | Title, size and minimum set; no icon (and the option is X11-only). |
| `--bench-startup` skips network, uses a supplied DB, exits 0 | PARTIAL | Exits 0 on the first painted list, but `Init` still performs a network bootstrap. |
| Graceful shutdown: `Shutdown`, cancel pollers, WAL checkpoint | MET | Shell Drop sends `Shutdown`; `CoreHandle::join` waits for the checkpoint. |
| `gpui_kit::init` before `open_window` | MET | `main.rs`. |
| Event pump on a GPUI task with drop rules | MET | `AppShell::new`; tests. |
| Auth gate with a loading spinner | PARTIAL | Button label switches to "Connecting..."; no spinner widget. |
| Sidebar workspace `Select` | GAP | Workspace is a label; `CoreCommand::SelectWorkspace` has no caller. |
| Sidebar "My Tasks" entry | GAP | Removed at the user's request; core support remains. The spec needs amending. |
| Sidebar projects and sync spinner with progress | PARTIAL | Projects and a sync label/dot exist; progress is never populated. |
| Header: container title, List/Board toggle | MET | Header with icon actions and a toggled view control. |
| Header "+ Add Task" | GAP | Removed from scope; subtask creation is the only creation path. |
| List: collapsible section headers | GAP | Section headers render with a chevron but do not collapse. |
| List: virtualized rows with checkbox, red due badge, assignee, subtask count | MET | `v_virtual_list`; due chip turns danger-coloured; avatar replaces the pill. |
| Board: horizontal columns, cards, section picker (DnD optional) | MET | Responsive column width; section `Select` in the drawer. |
| Drawer `Resizable` | GAP | Fixed width derived from the viewport (300-440 px). |
| Drawer fields: title, completion, assignee, `DatePicker`, section, Markdown plus Textarea, subtasks, comments, Esc/X | MET | All present, plus outside-click close. |
| Drawer due-time (`due_at`) path | GAP | `DueUpdate::DateTime` is never constructed. |
| Palette via `component::command` | GAP | Custom `Input` plus result list. |
| Palette index updated on snapshot/create/update/delete/temp-replace | MET | `merge_search_entry`; tested indirectly. |
| Palette quick actions (New Task, Sync Now, Toggle List/Board) | GAP | None. |
| Notifications through `window.push_notification` | MET | Plus the Inbox view. |
| Keyboard: `Esc`, `N` quick-add, `Cmd/Ctrl+K` | PARTIAL | Esc and Cmd/Ctrl+K bound at the shell root (needs a focused element); `N` missing. |

### 6. Milestone gates

| Gate | Verdict | Evidence / note |
|------|---------|-----------------|
| M1: wiremock gate | PARTIAL | Pagination, 429 retry, initial 412, `has_more`, 401/403, POST-no-retry and write envelopes covered. Missing: paused-clock retry test (no `tokio::time::pause`) and an API-level expired-token 412 test. |
| M2: core gate | PARTIAL | Multi-homed memberships, ordering, rollback, cascade, 23.5 h recrawl, tombstones and the My Tasks fallback covered. Missing: kill-mid-mutation crash test, temp-to-real gid event test, engine-level echo test. |
| M3: shell gate | PARTIAL | UI tests and build pass; the startup-time gate fails (memory passes). |
| M4: drawer gate | PARTIAL | Clippy/tests pass; reconciliations are covered by core tests but persistence is manual; due-time and palette-component items are open. |
| M5: board/release gate | GAP | Board and section picker done; `cargo build --release` and the bench target are not met, and there is no release CI job. |

### 7. Deferred scope

| Requirement | Verdict | Evidence |
|-------------|---------|----------|
| Tags, favourites, offline queue, OAuth/multi-account, task delete, comment edit/delete, custom fields/portfolios/goals/webhooks absent | MET | Nothing in the schema, client or UI implements them. |

### 8. Changelog obligations (E1-E21)

| Item | Verdict | Note |
|------|---------|------|
| E1-E6 | MET | Data envelope, single `get_events`, 401/403 split, method-aware retries, tags dropped, favourites dropped. |
| E7 `raw_json` and `pending_mutations` | PARTIAL | `raw_json` restore works; `pending_mutations` exists but nothing writes it (the spec calls it optional). |
| E8-E10 | MET | `TempIdReplaced`, cascade, poll-keyed echo suppression. |
| E11 My Tasks fallback, `has_more`, `undeleted`, triage, `limit=100` | PARTIAL | All in core; the shell no longer exposes My Tasks and `project` events are untriaged. |
| E12-E16 | MET | Payloads, `requested_gid`, DnD pointer plus section picker, `DueUpdate`, searchable scope. |
| E17-E19 | MET | Toolchain/version recorded, keyring features match, CI matrix and Linux deps present. |
| E20 | PARTIAL | `uuid` and the fixture script exist; `sysinfo` is not a dev-dependency; no paused-clock retry tests. |
| E21 | MET | Milestone gates updated to the contracts. |

---

## 2. Where SPEC3 itself needs amending

These are defects in the document, independent of the code:

| # | Section | Problem | Suggested change |
|---|---------|---------|------------------|
| S1 | 3.2 | `NotFound` is shown as a unit variant; the implementation carries an Asana message. | Show `NotFound { message: String }`. |
| S2 | 3.4 | Lists `PATCH` among idempotent methods, but Asana has no `PATCH /tasks/{gid}` (404); the client uses `PUT`. | Replace `PATCH` with `PUT` and note that task updates are `PUT`. |
| S3 | 3.6 | Signature omits the container kind, and the `addProject` branch cannot be reached by the shell. | Add a container kind (or move intents) and state that cross-project moves are API-level only until the UI exposes them. |
| S4 | 4.1 | `app_settings` names `last_container_gid`; code and fixture use `active_container_gid`. | Rename one side; the spec should use `active_container_gid`, which is what is persisted. |
| S5 | 4.4 | "Per-task FIFO queue" implies concurrent keys; the engine awaits each command, so ordering is global. | Either require an off-loop dispatch design (prepare, await, outcome) or state that writes are serialized and the queue is bookkeeping. |
| S6 | 4.4 | Requires re-fetching restored GIDs after a crash; not implemented. | Keep the requirement and schedule it, or drop it explicitly. |
| S7 | 4.5 | Requires `SyncStateChanged { progress }`; nothing produces it. | Require a page counter and implement it, or remove the field. |
| S8 | 5.1 | `--bench-startup` must skip network sync; it still runs `Init`. | Specify an offline bootstrap path (load cache, emit snapshot, do not call the API). |
| S9 | 5.1 | "bundled app icon" is not actionable on Windows, where `WindowOptions::icon` is X11-only. | Scope the icon to Linux, or describe a titlebar/asset strategy. |
| S10 | 5.2 | Requires a My Tasks entry, removed at the user's request. | Record the removal as a v1 deviation or restore the entry. |
| S11 | 6 (M1) | Requires paused-clock 429 tests; none exist. | Implement with `tokio::time::pause`, or drop the requirement. |
| S12 | 6 (M2) | Requires kill-mid-mutation recovery and temp-to-real gid tests; neither exists. | Keep, and add the tests. |
| S13 | 2.2 | Lists `sysinfo` as a dev-dependency, but the RSS bench lives in `src`. | Move it to normal dependencies in the spec. |
| S14 | 2.2 | Requires `nucleo-matcher`; the app uses a local scorer. | Require the crate, or accept the local scorer and delete the dependency line. |
| S15 | 3.1 | Requires generated types "checked in"; the code is hand-written. | Mark codegen optional, or require "typed models, however produced". |
| S16 | 5.2 | Requires collapsible section headers; they are static. | Implement collapse or relax the phrase. |

Two further prose inconsistencies:

- **3.1 asks for "Apache-2.0 attribution"** while the upstream `Asana/openapi` repository ships an MIT licence (recorded in `specs/SOURCE.md`). The spec text is wrong.
- **1.2.2 points at `gpui-kit.com` widget docs**, a network dependency; the pinned crate sources are the reliable reference for this tree.

---

## 3. README audit

Checked line by line. "Fixed" means this pass changed the README; "open" means the claim needs code work rather than prose.

| # | Original claim | Reality | Action |
|---|----------------|---------|--------|
| R1 | Status table M4 includes "quick add" | No standalone quick-add; only inline subtask creation | Fixed |
| R2 | Status table M5 "release polish" implemented | Release build/CI gate unmet | Fixed |
| R3 | "`asana-app` does not depend on `gpui-kit` yet" | It does | Fixed |
| R4 | `db.rs`: "schema v1" | Schema is v2 (adds the pending-row index) | Fixed |
| R5 | "per-task FIFO queue" | Queue is bookkeeping; commands are serialized | Fixed |
| R6 | "24 h sync-token expiry" | 23.5 h | Fixed |
| R7 | "My Tasks ... re-fetches every tick" as a view | Core only; the shell no longer offers it | Fixed |
| R8 | "46 tests (16/13/6/7/4)" | 55 tests (16/15/9/11/4) | Fixed |
| R9 | Bench "against the 10k-task fixture" with "836 tasks" | Figures predate the redesign; 836 is the active project, not the fixture | Annotated; re-measure open |
| R10 | Broken backtick in "currently 18 ms" | Markdown typo | Fixed |
| R11 | "`windows-latest` CI ... can build `--release`" | No release job exists | Fixed |
| R12 | "`Cmd/Ctrl+K` binding landed" | Bound at the shell root, so it needs a focused element | Caveat added; interaction unverified |
| R13 | Default cache is the APPDATA path | Fallback chain ends at the working directory (observed here) | Fixed |
| R14 | Failures surface "in the status strip" | Also in the Inbox; the strip keeps only warnings/errors | Fixed |
| R15 | Commands omit the binary build and shell tests | Missing | Fixed |
| R16 | CI table presented as if it runs | No remote configured; the workflow never executed | Note added; open |
| R17 | "`next_page.offset` is followed" | Pages follow `next_page.path` verbatim (offset repaired) | Fixed |
| R18 | 429 "exponential backoff" | True; no jitter, which the spec asks for | Note added; open |
| R19 | Missing an explicit open-items list | - | Added, pointing at this audit |

The README's code samples, module table (after R4-R6), write-method section,
guarantees (after R17-R18) and the "validating the drawer" steps are otherwise
accurate.

---

## 4. `specs/SOURCE.md`

| Finding | Action |
|---------|--------|
| Code spans used `~text~` (AsciiDoc-style), which Markdown renders literally | Replaced with backticks |
| Stray backtick before "3.5 MB" | Removed |
| Says the upstream licence is MIT while SPEC3 asks for Apache-2.0 | Note added; recorded as a spec defect above |
| "460+ schemas" describes upstream; the trimmer keeps 77 components | Left as-is (it describes the upstream document) |

---

## 5. Legacy specifications

| File | Status |
|------|--------|
| `SPEC.md` | Original draft. Superseded; a banner now points at SPEC3. |
| `SPEC2.md` | Second draft. Superseded; banner added. |
| `SPEC2-ERRATA.md` | Historical review. Banner added; not maintained. |

No contradictions were found that would mislead an implementer once the banners
are present; the three files are only referenced from the README.

---

## 6. Documentation changes applied in this pass

- README: 18 factual corrections plus an Open items section (R1-R18).
- `specs/SOURCE.md`: Markdown code spans, stray backtick, licence note.
- `SPEC.md`, `SPEC2.md`, `SPEC2-ERRATA.md`: superseded/historical banners.
- `AUDIT.md`: pointer to this document.

## 7. Remaining documentation work

- Re-measure the startup benchmark after the redesign and replace the numbers in the README (or delete the section until the metric decision is made).
- Amend SPEC3 for S1-S16 once the code decisions are made; until then this audit is the record of divergence.
- If My Tasks stays removed, SPEC3 5.2 and 6 need the deviation written down.
- Add the release CI job before claiming "Milestone 5 implemented" in the status table.
