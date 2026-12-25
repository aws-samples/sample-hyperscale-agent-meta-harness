# tools/provenance

## Purpose

Exact immutable provenance for platform-scoped tools in `tools.lock`.

## Ownership

Owned by `tools/AGENTS.md`.

## Local Contracts

- `cargo-audit-0.22.2.json` pins both Linux release assets, source tag/commit/tree, release workflow, manifest and dual license identities.
- `osv-scanner-2.6.0.json` pins both Linux release assets, checksum and attestation records, source commit/tree, release build and Apache-2.0 license.
- Records contain metadata and hashes only. Archives, binaries, source, and license bytes remain task-local.

## Work Guidance

## Verification

Run `scripts/tests/test_tools_lock.py`.

## Child DOX Index

None.
