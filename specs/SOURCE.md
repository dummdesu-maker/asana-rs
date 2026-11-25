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

## Trimming

The document is `3.5 MB and defines 460+ schemas. If full-spec generation
produces uncompilable unions or unacceptable build times, run:

```text
python scripts/trim_oas.py specs/asana_oas.yaml specs/asana_oas.trimmed.yaml
```

The trimmer is deterministic (sorted keys, 2-space indentation) and keeps only
the paths listed in `KEEP_PATHS` plus every schema and parameter they
transitively reference. Never hand-edit either YAML file without updating the
script.
