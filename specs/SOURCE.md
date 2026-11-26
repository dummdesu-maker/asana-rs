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

## Provenance

Downloaded from the commit-pinned raw URL:

```text
https://raw.githubusercontent.com/Asana/openapi/466e40b476c01ed5e50543a5616bc83d136aba14/defs/asana_oas.yaml
```

The spec is vendored so that codegen is reproducible and `build.rs` never
fetches anything. Do not track floating `master`: update the commit SHA above,
re-download, and refresh the checksum.

## Licence and attribution

The upstream `Asana/openapi` repository is published under the MIT licence.
The document is redistributed here unmodified for local code generation only.
See https://github.com/Asana/openapi/blob/master/LICENSE for the canonical text.

Note: SPEC3 section 3.1 asks for "Apache-2.0 attribution". The upstream
repository ships an MIT licence, so this document follows the upstream
licence; the SPEC text should be corrected rather than this file.

## Findings from exercising the document

1. **The OAS does not declare `GET /users/me`.** The only occurrence of that
   path is inside a prose example. Asana supports it at runtime, so the client
   implements it by hand and `scripts/trim_oas.py` deliberately excludes it
   from `KEEP_PATHS`. Any future codegen will not emit it.
2. **Status codes are unquoted integers upstream** (`200:` rather than `"200"`),
   which YAML parses as `int` keys. OpenAPI requires strings, and consumers such
   as validators and generators reject integer keys, so the trimmer normalises
   every `responses` key to a string.
3. **`GET /users/{user_gid}/favorites` exists** (line 70212 of the vendored
   copy). Project favourites are therefore an available API surface, not a
   missing one; they stay out of scope only because favourites are a mixed
   resource list that needs its own table.

## Trimming

The document is 3.5 MB and defines 460+ schemas. If full-spec generation
produces uncompilable unions or unacceptable build times, run:

```text
python scripts/trim_oas.py specs/asana_oas.yaml specs/asana_oas.trimmed.yaml
```

The trimmer is deterministic (sorted keys, 2-space indentation) and keeps only
the paths listed in `KEEP_PATHS` plus every schema and parameter they
transitively reference. Never hand-edit either YAML file without updating the
script.