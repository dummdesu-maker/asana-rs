#!/usr/bin/env python3
"""Generate the deterministic 10k-task SQLite fixture used by --bench-startup.

The schema mirrors SPEC4 section 4.1 closely enough for startup measurements:
Milestone 2 owns the real migrations, this script only seeds data.

Usage:
    python scripts/gen_fixture.py --out bench/asana_cache.db --tasks 10000
"""

from __future__ import annotations

import argparse
import random
import sqlite3
from datetime import date, timedelta
from pathlib import Path

SCHEMA = """
CREATE TABLE IF NOT EXISTS workspaces (gid TEXT PRIMARY KEY, name TEXT NOT NULL, is_organization INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS users (gid TEXT PRIMARY KEY, name TEXT NOT NULL, email TEXT);
CREATE TABLE IF NOT EXISTS workspace_users (workspace_gid TEXT NOT NULL, user_gid TEXT NOT NULL, PRIMARY KEY (workspace_gid, user_gid));
CREATE TABLE IF NOT EXISTS projects (gid TEXT PRIMARY KEY, workspace_gid TEXT NOT NULL, name TEXT NOT NULL, color TEXT, archived INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS sections (gid TEXT PRIMARY KEY, container_gid TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS tasks (gid TEXT PRIMARY KEY, parent_gid TEXT, name TEXT NOT NULL, completed INTEGER NOT NULL,
    due_on TEXT, due_at TEXT, assignee_gid TEXT, assignee_name TEXT, notes TEXT, html_notes TEXT, notes_md TEXT,
    num_subtasks INTEGER NOT NULL DEFAULT 0, modified_at TEXT, sync_pending INTEGER NOT NULL DEFAULT 0, raw_json TEXT);
CREATE TABLE IF NOT EXISTS task_memberships (task_gid TEXT NOT NULL, container_gid TEXT NOT NULL, section_gid TEXT,
    position INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (task_gid, container_gid));
CREATE TABLE IF NOT EXISTS stories (gid TEXT PRIMARY KEY, task_gid TEXT NOT NULL, created_by_name TEXT, text TEXT,
    html_text TEXT, text_md TEXT, resource_subtype TEXT, created_at TEXT);
CREATE INDEX IF NOT EXISTS idx_memberships_container_pos ON task_memberships(container_gid, section_gid, position);
CREATE INDEX IF NOT EXISTS idx_tasks_assignee_completed ON tasks(assignee_gid, completed);
CREATE INDEX IF NOT EXISTS idx_tasks_parent ON tasks(parent_gid);
CREATE INDEX IF NOT EXISTS idx_projects_workspace ON projects(workspace_gid, archived);
CREATE INDEX IF NOT EXISTS idx_sections_container_pos ON sections(container_gid, position);
CREATE TABLE IF NOT EXISTS app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sync_tokens (resource_gid TEXT PRIMARY KEY, token TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS pending_mutations (id INTEGER PRIMARY KEY, task_gid TEXT NOT NULL, op_json TEXT NOT NULL, created_at INTEGER NOT NULL);
PRAGMA user_version = 1;
"""

PROJECTS = 12
SECTIONS = 4


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default="bench/asana_cache.db")
    parser.add_argument("--tasks", type=int, default=10_000)
    args = parser.parse_args()

    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    if out.exists():
        out.unlink()

    rng = random.Random(42)
    today = date(2026, 11, 25)
    connection = sqlite3.connect(out)
    connection.executescript(SCHEMA)
    connection.execute("PRAGMA journal_mode=WAL")
    connection.execute(
        "INSERT OR REPLACE INTO app_settings (key, value) VALUES ('last_workspace_gid', 'w1')",
    )
    connection.execute(
        "INSERT OR REPLACE INTO app_settings (key, value) VALUES ('active_container_gid', 'p0')",
    )
    connection.execute(
        "INSERT OR REPLACE INTO app_settings (key, value) VALUES ('view_mode', 'list')",
    )

    connection.execute("INSERT INTO workspaces VALUES ('w1', 'Acme', 1)")
    connection.execute("INSERT INTO users VALUES ('u1', 'Ada Lovelace', 'ada@example.com')")
    connection.execute("INSERT INTO workspace_users VALUES ('w1', 'u1')")

    section_gids: list[tuple[str, str, int]] = []
    for project in range(PROJECTS):
        project_gid = f"p{project}"
        connection.execute(
            "INSERT INTO projects VALUES (?, 'w1', ?, ?, 0)",
            (project_gid, f"Project {project:02d}", "dark-green"),
        )
        for position in range(SECTIONS):
            section_gid = f"s{project}-{position}"
            connection.execute(
                "INSERT INTO sections VALUES (?, ?, ?, ?)",
                (section_gid, project_gid, f"Section {position}", position),
            )
            section_gids.append((project_gid, section_gid, position))

    tasks = []
    memberships = []
    for index in range(args.tasks):
        project_gid, section_gid, position = section_gids[index % len(section_gids)]
        due = today + timedelta(days=rng.randint(-10, 30)) if index % 3 else None
        tasks.append(
            (
                f"t{index}",
                f"Task {index:05d}",
                1 if index % 7 == 0 else 0,
                due.isoformat() if due else None,
                "u1" if index % 2 else None,
                "Ada Lovelace" if index % 2 else None,
                index % 5,
                f"2026-11-{(index % 24) + 1:02d}T12:00:00.000Z",
            )
        )
        memberships.append((f"t{index}", project_gid, section_gid, position))

    connection.executemany(
        "INSERT INTO tasks (gid, name, completed, due_on, assignee_gid, assignee_name, num_subtasks, modified_at)"
        " VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        tasks,
    )
    connection.executemany(
        "INSERT INTO task_memberships (task_gid, container_gid, section_gid, position) VALUES (?, ?, ?, ?)",
        memberships,
    )
    connection.commit()
    connection.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    connection.close()
    print(f"wrote {out} with {args.tasks} tasks across {PROJECTS} projects")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())