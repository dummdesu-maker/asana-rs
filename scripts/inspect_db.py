#!/usr/bin/env python3
"""Inspect an asana-rs SQLite cache without sqlite3 CLI.

Read-only. Handles the reduced schema that scripts/gen_fixture.py writes.
"""

from __future__ import annotations

import argparse
import json
import os
import sqlite3
import sys
import tempfile
from pathlib import Path

TABLES = (
    "workspaces",
    "users",
    "workspace_users",
    "projects",
    "sections",
    "tasks",
    "task_memberships",
    "stories",
    "sync_tokens",
    "notifications",
    "app_settings",
)


def default_db() -> Path:
    candidates = []
    if appdata := os.environ.get("APPDATA"):
        candidates.append(Path(appdata) / "asana-rs" / "asana-rs" / "data" / "asana_cache.db")
    if local := os.environ.get("LOCALAPPDATA"):
        candidates.append(Path(local) / "asana-rs" / "asana-rs" / "cache" / "asana_cache.db")
    candidates.append(Path(tempfile.gettempdir()) / "asana-rs" / "asana_cache.db")
    candidates.append(Path.cwd() / "asana_cache.db")
    return next((path for path in candidates if path.exists()), candidates[0])


def table_exists(conn: sqlite3.Connection, name: str) -> bool:
    row = conn.execute(
        "select 1 from sqlite_master where type = 'table' and name = ?", (name,)
    ).fetchone()
    return row is not None


def inspect(path: Path, integrity: bool) -> dict:
    if not path.exists():
        raise SystemExit(f"no cache at {path} (use --db or --print-db-path)")
    conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    try:
        version = conn.execute("pragma user_version").fetchone()[0]
        check = conn.execute("pragma quick_check").fetchone()[0] if integrity else None
        counts = {
            name: conn.execute(f"select count(*) from {name}").fetchone()[0]
            for name in TABLES
            if table_exists(conn, name)
        }
        pending = []
        if table_exists(conn, "tasks"):
            pending = [
                {"gid": gid, "name": name}
                for gid, name in conn.execute(
                    "select gid, name from tasks where sync_pending = 1 order by name"
                )
            ]
        settings = {}
        if table_exists(conn, "app_settings"):
            for key, value in conn.execute("select key, value from app_settings order by key"):
                settings[key] = value if not key.startswith("custom_fields:") else "<json>"
        return {
            "path": str(path),
            "schema_version": version,
            "integrity": check,
            "tables": counts,
            "pending_tasks": pending,
            "settings": settings,
        }
    finally:
        conn.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", type=Path, default=None, help="cache path (default: resolved app cache)")
    parser.add_argument("--json", action="store_true", help="emit machine-readable JSON")
    parser.add_argument("--integrity", action="store_true", help="run PRAGMA quick_check")
    args = parser.parse_args()

    report = inspect(args.db or default_db(), args.integrity)
    if args.json:
        json.dump(report, sys.stdout, indent=2)
        print()
        return 0

    print(f"path     {report['path']}")
    print(f"schema   {report['schema_version']}")
    if report["integrity"] is not None:
        print(f"integrity {report['integrity']}")
    for name, count in report["tables"].items():
        print(f"{name:<16} {count}")
    if report["pending_tasks"]:
        print("pending tasks")
        for task in report["pending_tasks"]:
            print(f"  {task['gid']}  {task['name']}")
    if report["settings"]:
        print("settings")
        for key, value in report["settings"].items():
            print(f"  {key} = {value}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
