# fixtures/lifecycle

## Purpose

Test data of the lifecycle validation: the baseline rule file and the earlier texts of the lifecycle pack files that tests compare against.

## Ownership

Owned by `fixtures/AGENTS.md`. Read by `crates/ham-e2e` (the driver and its tests).

## Local Contracts

- `research-judge-output-keyless.txt` is the same output for a keyless run of the repository sub-leg (`--without-key`): E0, E3, E4 and E13 not run, the key-free checks passing, E11 included since the judges' collection sends the gate probe; the verdict line is the one a keyless run prints.

## Work Guidance

- A new field of the judges' lines is added here first, with a test of the parser that fails without it.

## Verification

## Child DOX Index

None.
