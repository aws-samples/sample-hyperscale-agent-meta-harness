# tools

## Purpose

Immutable provenance records for host tools pinned by the root `tools.lock`.

## Ownership

Owned by the root contract. `tools.lock` remains at the repository root; records under `provenance/` bind selected release assets to exact source and license identities.

## Local Contracts

- Tool binaries and archives remain task-local and are never committed here.
- A provenance record changes with its matching `tools.lock` entry and is checked by `scripts/tests/test_tools_lock.py`.
- `cargo-audit`, `osv-scanner`, uv, cargo-nextest and gitleaks have exact Linux x86_64/aarch64 release assets and version probes. Cargo-audit and OSV-Scanner also carry source/build/license provenance records. The ARM gate-tools CPython asset is exact and one-platform. The installer never falls back across platforms.

## Work Guidance

## Verification

Run `python3.12 -B -m unittest discover -s scripts/tests -p 'test_tools_lock.py'`.

## Child DOX Index

| Path | Covers |
| --- | --- |
| `provenance/AGENTS.md` | Exact source, asset, build and license identities for platform-scoped dependency scanners |
