---
type: decision
id: ADR-0012
title: Test against a real PostgreSQL in a container
status: accepted
date: 2024-10-21
paths: tests/
subjects: testing
description: Tests that touch storage run against PostgreSQL 16 in a throwaway container with trust authentication on 127.0.0.1.
---

# ADR-0012: Test against a real PostgreSQL in a container

## Context

Tests on a fake store missed constraint errors.

## Decision

A test that touches storage starts PostgreSQL 16 in a throwaway container with trust authentication on 127.0.0.1; it never uses a shared database or a stored password. Pure functions keep plain unit tests.

## Consequences

Storage tests are slower and need a container runtime; they find what the fake missed.
