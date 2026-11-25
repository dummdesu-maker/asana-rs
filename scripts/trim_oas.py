#!/usr/bin/env python3
"""Deterministically subset the vendored Asana OAS (SPEC3 section 3.1).

The full document is ~3.5 MB and defines 460+ schemas; generating all of them
is slow and surfaces unsupported unions. This script keeps only the paths the
Milestone 1 client uses, plus every schema/parameter they transitively
reference, and writes a stable YAML file (sorted keys, 2-space indent) so the
output is reproducible.

Usage:
    python scripts/trim_oas.py specs/asana_oas.yaml specs/asana_oas.trimmed.yaml

Requires PyYAML.
"""

from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

try:
    import yaml
except ImportError:  # pragma: no cover - environment guard
    sys.exit("PyYAML is required: pip install pyyaml")

KEEP_PATHS = (
    "/users/me",
    "/workspaces",
    "/workspaces/{workspace_gid}/users",
    "/workspaces/{workspace_gid}/projects",
    "/projects/{project_gid}",
    "/projects/{project_gid}/sections",
    "/projects/{project_gid}/tasks",
    "/sections/{section_gid}/addTask",
    "/tasks",
    "/tasks/{task_gid}",
    "/tasks/{task_gid}/subtasks",
    "/tasks/{task_gid}/stories",
    "/tasks/{task_gid}/addProject",
    "/users/{user_gid}/user_task_list",
    "/user_task_lists/{user_task_list_gid}/tasks",
    "/events",
)


def refs_of(node: Any) -> set[str]:
    """Collect every local ~$ref~ target below ~node~."""
    found: set[str] = set()
    if isinstance(node, dict):
        for key, value in node.items():
            if key == "$ref" and isinstance(value, str) and value.startswith("#/"):
                found.add(value)
            else:
                found |= refs_of(value)
    elif isinstance(node, list):
        for item in node:
            found |= refs_of(item)
    return found


def lookup(document: dict[str, Any], ref: str) -> Any:
    node: Any = document
    for part in ref.removeprefix("#/").split("/"):
        node = node[part]
    return node


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 2

    source = Path(sys.argv[1])
    target = Path(sys.argv[2])
    document = yaml.safe_load(source.read_text(encoding="utf-8"))

    paths = document.get("paths", {})
    missing = [path for path in KEEP_PATHS if path not in paths]
    if missing:
        print(f"warning: paths not present in the source spec: {missing}", file=sys.stderr)

    kept_paths = {path: paths[path] for path in KEEP_PATHS if path in paths}
    pending: list[str] = sorted(refs_of(kept_paths))
    components: dict[str, dict[str, Any]] = {}
    seen: set[str] = set()

    while pending:
        ref = pending.pop()
        if ref in seen:
            continue
        seen.add(ref)
        node = lookup(document, ref)
        section, name = ref.removeprefix("#/").split("/", 1)
        components.setdefault(section, {})[name.split("/")[-1]] = node
        pending.extend(sorted(refs_of(node) - seen))

    trimmed = {
        "openapi": document.get("openapi"),
        "info": document.get("info"),
        "servers": document.get("servers"),
        "paths": kept_paths,
        "components": components,
    }
    target.write_text(
        yaml.safe_dump(trimmed, sort_keys=True, allow_unicode=True, width=100),
        encoding="utf-8",
    )
    print(
        f"wrote {target} ({target.stat().st_size} bytes): "
        f"{len(kept_paths)} paths, {sum(len(v) for v in components.values())} components"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
