# Vendored Asana OpenAPI specification

| Field | Value |
|-------|-------|
| Repository | https://github.com/Asana/openapi |
| File | `defs/asana_oas.yaml` |
| Pinned commit | `466e40b476c01ed5e50543a5616bc83d136aba14` |
| Commit date | 2026-11-23T15:48:27Z ("Automated build docs: 2026-11-23 15:48:27") |
| Local path | `specs/asana_oas.yaml` |
| Size | 3,486,286 bytes |
| SHA-256 | `48609ae9b7e203fc352cc47f72ac8804aba491ddf1409ec873480f2278ae6131` |
| Retrieved | 2026-11-25 |
| Contents | 192 paths, 304 schemas, 79 shared parameters, 12 shared responses, 2 security schemes |

## Provenance

Downloaded from the commit-pinned raw URL:

~~~text
https://raw.githubusercontent.com/Asana/openapi/466e40b476c01ed5e50543a5616bc83d136aba14/defs/asana_oas.yaml
~~~

The spec is vendored so that codegen is reproducible and `build.rs` never
fetches anything. Do not track floating `master`: update the commit SHA above,
re-download, and refresh the checksum.

## Licence and attribution

The upstream `Asana/openapi` repository is published under the MIT licence.
The document is redistributed here unmodified for local code generation only.
See https://github.com/Asana/openapi/blob/master/LICENSE for the canonical text.

Note: an earlier draft asked for "Apache-2.0 attribution". The upstream repository
ships an MIT licence; SPEC4 section 3.1 records MIT as the contract, so this file
and the specification agree.

## Findings from exercising the document

1. **The OAS does not declare `GET /users/me`.** The only occurrence of that
   path is inside a prose example. Asana supports it at runtime, so the client
   implements it by hand and `scripts/trim_oas.py` deliberately excludes it
   from `KEEP_OPERATIONS`. Any future codegen will not emit it.
2. **Status codes are unquoted integers upstream** (`200:` rather than `"200"`),
   which YAML parses as `int` keys. OpenAPI requires strings, and consumers such
   as validators and generators reject integer keys, so the trimmer normalises
   every `responses` key to a string.
3. **`GET /users/{user_gid}/favorites` exists** (line 70212 of the vendored
   copy). Project favourites are therefore an available API surface, not a
   missing one; they stay out of scope only because favourites are a mixed
   resource list that needs its own table.
4. **Security lives beside the reference graph, not inside it.** The document
   declares `security` at the root and on every operation, and defines the
   schemes separately under `components/securitySchemes`. A closure that follows
   only `$ref` misses both, which is how an earlier trim produced a document
   whose 24 operations required `personalAccessToken` and `oauth2` without
   defining either. The trimmer now copies the root `security` block and both
   schemes, and refuses to write a document whose requirements name a missing
   scheme.
5. **Operation tags are the same trap.** Every operation carries `tags`, whose
   definitions live in the root `tags` array. The trimmer now keeps exactly the
   definitions the kept operations use (8 of 53) and verifies the match.
6. **Compact response schemas do not declare `opt_fields` additions.**
   `/workspaces/{workspace_gid}/projects` is typed as `ProjectCompact`
   (`gid`, `name`, `resource_subtype`, `resource_type`), yet the endpoint accepts
   an `opt_fields` parameter that can return `archived`, `color` and more, and a
   boolean `archived` query filter. The client therefore passes
   `archived=false` and does not depend on a field the schema does not promise.
   `WorkspaceCompact` has the same shape: `is_organization` is requested and
   stored but not declared. A generated model from this document would be
   narrower than the live payload.
7. **`TaskBase.memberships` contradicts itself.** It is marked
   `readOnly: true`, while its description calls it *create-only* and says the
   array can place a new task in a section at creation time. The client sends it
   only when creating a task into a section of a real project, and only with a
   project gid; a generated request model would omit the field, so a future
   codegen step has to reintroduce it deliberately.
8. **The keep list is a development superset, not just today's calls.** It holds
   the operations the client performs plus the ones its next features are
   expected to need, selected per operation so an unused method never comes
   along. `DELETE /tasks/{task_gid}` is in on purpose: task deletion is deferred
   by SPEC4 section 7, not cancelled.

## Trimming

The full document is 3.5 MB with 192 paths and 304 schemas. The trim keeps a
development superset — the operations the client calls today, plus the ones its
next features are expected to need — with every schema, parameter and response
they reference, the security schemes they require and the tags they are filed
under:

~~~text
python scripts/trim_oas.py specs/asana_oas.yaml specs/asana_oas.trimmed.yaml
~~~

Output: **41 paths, 113 components** (86 schemas, 19 parameters, 6 responses, 2
security schemes), **13 tags**, about 866 KB. Two runs are byte-identical.

Selection is per operation, not per path, so an unused method never tags along
with a used one. Keeping an extra operation costs nothing at runtime: the trimmed
document is a codegen input, not something the application loads.

The trimmer validates before writing: every `$ref` must resolve, every security
requirement must name a retained scheme, and every operation tag must have a
retained definition. The CI job runs it twice, compares the results, and asserts
the `412` response still carries its `sync` token.

The trimmer never hand-edits the document: `KEEP_OPERATIONS` in
`scripts/trim_oas.py` is the single place to add an operation.
