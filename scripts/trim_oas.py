#!/usr/bin/env python3
"""Deterministically subset the vendored Asana OAS (SPEC4 section 3.1).

The full document is 3.5 MB with 192 paths and 304 schemas; generating all of it
is slow and surfaces unsupported unions. This script keeps only the operations
the client calls, every schema/parameter/response they transitively reference,
the security schemes they require and the tag definitions they are filed under,
and writes a stable YAML file (sorted keys, 2-space indent) so the output is
reproducible.

Whole path items are not kept: an operation the client never calls would otherwise
reach a future codegen as callable surface, including methods this client must not
have, such as deleting a task.

The result is checked before it is written: every reference must resolve, every
security requirement must name a retained scheme, and every operation tag must be
declared. Those are exactly the fields a reference-only closure drops silently.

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

HTTP_METHODS = ("get", "put", "post", "delete", "options", "head", "patch", "trace")

# The operations the client performs. Add one here, and only here, when the
# client starts calling it. NOTE: Asana does not declare GET /users/me (it is
# runtime-only behaviour), so the client implements it by hand.
KEEP_OPERATIONS = {
    "/events": ("get",),
    "/workspaces": ("get",),
    "/workspaces/{workspace_gid}/users": ("get",),
    "/workspaces/{workspace_gid}/projects": ("get",),
    "/projects/{project_gid}/sections": ("get",),
    "/projects/{project_gid}/tasks": ("get",),
    "/sections/{section_gid}/addTask": ("post",),
    "/tasks": ("post",),
    "/tasks/{task_gid}": ("get", "put"),
    "/tasks/{task_gid}/subtasks": ("get", "post"),
    "/tasks/{task_gid}/stories": ("get", "post"),
    "/tasks/{task_gid}/addProject": ("post",),
    "/users/{user_gid}/user_task_list": ("get",),
    "/user_task_lists/{user_task_list_gid}/tasks": ("get",),
}


def refs_of(node: Any) -> set[str]:
    """Collect every local reference target below node."""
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


def normalise_response_keys(paths: dict[str, Any]) -> None:
    """OpenAPI requires string status codes.

    The upstream Asana document writes them unquoted (200:), so YAML parses them
    as integers. Left as-is, validators and generators reject the trimmed
    document, so normalise every status key to a string in place.
    """
    for item in paths.values():
        for operation in item.values():
            if not isinstance(operation, dict):
                continue
            responses = operation.get("responses")
            if not isinstance(responses, dict):
                continue
            operation["responses"] = {str(code): value for code, value in responses.items()}


def _resolves(document: dict[str, Any], ref: str) -> bool:
    try:
        lookup(document, ref)
    except (KeyError, TypeError, IndexError):
        return False
    return True


def lookup(document: dict[str, Any], ref: str) -> Any:
    node: Any = document
    for part in ref.removeprefix("#/").split("/"):
        node = node[part]
    return node


def used_tags(paths: dict[str, Any]) -> set[str]:
    """Tag names the kept operations are grouped under."""
    names: set[str] = set()
    for item in paths.values():
        for operation in item.values():
            if isinstance(operation, dict):
                for tag in operation.get("tags") or []:
                    names.add(tag)
    return names


def kept_tags(document: dict[str, Any], names: set[str]) -> list[dict[str, Any]]:
    """Only the root tag definitions the kept operations reference."""
    return [tag for tag in document.get("tags") or [] if tag.get("name") in names]


def check_security(trimmed: dict[str, Any]) -> list[str]:
    """Every security requirement must name a scheme the document defines."""
    schemes = set((trimmed.get("components") or {}).get("securitySchemes") or {})
    problems: list[str] = []
    requirements: list[tuple[str, Any]] = [("the document root", trimmed.get("security") or [])]
    for path, item in trimmed["paths"].items():
        for method, operation in item.items():
            if isinstance(operation, dict) and operation.get("security"):
                requirements.append((f"{path} {method}", operation["security"]))
    for where, entries in requirements:
        for requirement in entries:
            for name in requirement:
                if name not in schemes:
                    problems.append(f"{where} requires the undefined scheme {name}")
    return problems


def check_tags(trimmed: dict[str, Any]) -> list[str]:
    """Every operation tag must have a root definition."""
    declared = {tag.get("name") for tag in trimmed.get("tags") or []}
    problems: list[str] = []
    for path, item in trimmed["paths"].items():
        for method, operation in item.items():
            if isinstance(operation, dict):
                for tag in operation.get("tags") or []:
                    if tag not in declared:
                        problems.append(f"{path} {method} uses the undeclared tag {tag}")
    return problems


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__)
        return 2

    source = Path(sys.argv[1])
    target = Path(sys.argv[2])
    document = yaml.safe_load(source.read_text(encoding="utf-8"))

    paths = document.get("paths", {})
    missing = [path for path in KEEP_OPERATIONS if path not in paths]
    if missing:
        print(f"warning: paths not present in the source spec: {missing}", file=sys.stderr)

    kept_paths: dict[str, Any] = {}
    dropped: list[str] = []
    for path, methods in KEEP_OPERATIONS.items():
        item = paths.get(path)
        if item is None:
            continue
        kept_item = {
            key: value for key, value in item.items() if key not in HTTP_METHODS or key in methods
        }
        for method in methods:
            if method not in item:
                dropped.append(f"{method.upper()} {path}")
        kept_paths[path] = kept_item
    if dropped:
        print(f"warning: operations not present in the source spec: {dropped}", file=sys.stderr)

    normalise_response_keys(kept_paths)

    pending: list[str] = sorted(refs_of(kept_paths))
    components: dict[str, dict[str, Any]] = {}
    seen: set[str] = set()

    while pending:
        ref = pending.pop()
        if ref in seen:
            continue
        seen.add(ref)
        parts = ref.removeprefix("#/").split("/")
        if len(parts) < 3 or parts[0] != "components":
            print(f"warning: skipping non-component reference {ref}", file=sys.stderr)
            continue
        group, name = parts[1], parts[2]
        node = lookup(document, f"#/components/{group}/{name}")
        components.setdefault(group, {})[name] = node
        pending.extend(sorted(refs_of(node) - seen))

    # The closure above only follows references, so it never sees the security
    # requirements every operation carries or the root tags those operations name.
    schemes = (document.get("components") or {}).get("securitySchemes") or {}
    if schemes:
        components["securitySchemes"] = schemes

    trimmed = {
        "openapi": document.get("openapi"),
        "info": document.get("info"),
        "servers": document.get("servers"),
        "security": document.get("security"),
        "tags": kept_tags(document, used_tags(kept_paths)),
        "paths": kept_paths,
        "components": components,
    }

    problems = [f"unresolved reference {ref}" for ref in refs_of(trimmed) if not _resolves(trimmed, ref)]
    problems += check_security(trimmed)
    problems += check_tags(trimmed)
    if problems:
        for problem in problems:
            print(f"error: {problem}", file=sys.stderr)
        return 1

    target.write_text(
        yaml.safe_dump(trimmed, sort_keys=True, allow_unicode=True, width=100),
        encoding="utf-8",
    )
    tag_count = len(trimmed["tags"])
    scheme_count = len(components.get("securitySchemes") or {})
    print(
        f"wrote {target} ({target.stat().st_size} bytes): "
        f"{len(kept_paths)} paths, {sum(len(v) for v in components.values())} components, "
        f"{tag_count} tags, {scheme_count} security schemes"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
