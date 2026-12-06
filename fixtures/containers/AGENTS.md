# fixtures/containers

## Purpose

The Testcontainers probe of the in-session container runtime: a tiny Maven project whose JUnit 5 test `PgIT` starts
`PostgreSQLContainer("postgres:16")` with a random password, connects and runs a query.

## Ownership

Owned by `fixtures/AGENTS.md`.

## Local Contracts

- `tcprobe/pom.xml` takes every version from Spring Boot 4.1.1's BOM (the version the enterprise sample builds on), the same artifacts the enterprise prompt names:
  `org.testcontainers:testcontainers-postgresql` and `testcontainers-junit-jupiter`, with no version of their own.
- The test database credential is generated at run time (`SecureRandom`); no literal credential is committed here (invariant 8).

## Work Guidance

Change the project only together with the smoke script's expectation (`2 tests successful`).

## Verification

## Child DOX Index

None.
