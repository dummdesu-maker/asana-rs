# Coding Agent Instructions — asana-rs

## Project Overview

Native Asana desktop client written in Rust using GPUI, SQLite, Tokio, and reqwest.

Read `README.md`, `SPEC4.md`, and `AUDIT.md` before making architectural changes.
For commands, log presets, cache inspection and the GPUI limits, read
`docs/DEBUGGING.md`.

## Architecture

- `crates/asana-api`: HTTP client, API models, pagination, transport and error handling.
- `crates/asana-core`: business logic, SQLite persistence, synchronization and optimistic mutations.
- `crates/asana-app`: GPUI UI, rendering, interactions and application state.
- `specs/`: authoritative vendored OpenAPI specifications.

Preserve the three-crate separation.

## Mandatory Debugging Protocol

Before modifying code:

1. Reproduce the reported issue.
2. Identify the responsible crate and execution path.
3. Read the relevant implementation and existing tests.
4. Trace the data flow from input to observable output.
5. Form a specific, falsifiable hypothesis.
6. Identify the smallest test that would reproduce the defect.

Do not begin speculative refactoring.

## Implementation Rules

- Prefer minimal, localized changes.
- Do not modify unrelated files.
- Do not change public protocol types without checking both producers and consumers.
- Preserve SQLite migration compatibility.
- Preserve optimistic mutation rollback behavior.
- Preserve asynchronous task and event ordering.
- Never assume Asana API behavior from OpenAPI alone when runtime behavior can be verified.
- Do not introduce new dependencies without explaining why.
- Do not suppress compiler warnings to make a build pass.
- Do not delete tests to resolve failures.

## Testing Requirements

After modifications, run the smallest relevant test first.

Then run the same gates CI runs:

```text
cargo fmt-check
cargo lint
cargo test-all --locked
```

`cargo test --workspace` is the fallback when nextest is not installed.
`.cargo/config.toml` points build-script `TMP`/`TEMP` at `target/`, so a fresh
Windows checkout needs no manual temp-directory setup.

For UI changes, verify the actual rendered application and interaction whenever
possible.

For API changes, use deterministic mocked responses. Never require a production
Asana account for ordinary unit tests.

## Debugging Requirements

When a test fails:

1. Read the complete error output.
2. Identify the first relevant failure.
3. Trace the failure to its source.
4. Avoid changing multiple unrelated components.
5. Rerun the previously failing test after fixing it.

Do not claim a fix is verified unless the relevant test or reproduction has actually passed.

## Completion Report

Every completed task must report:

- Root cause.
- Files modified.
- Changes implemented.
- Tests executed.
- Test results.
- Remaining uncertainties.

Distinguish between verified behavior and assumptions.
