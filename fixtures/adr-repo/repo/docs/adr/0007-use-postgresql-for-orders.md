---
type: decision
id: ADR-0007
title: Use PostgreSQL for order storage
status: accepted
date: 2024-05-14
supersedes: ADR-0002
paths: orders/db.py, orders/migrations/
subjects: storage, migrations
description: Orders live in PostgreSQL 16; schema changes are numbered SQL files under orders/migrations.
---

# ADR-0007: Use PostgreSQL for order storage

## Context

The service runs as several instances that write orders at the same time (ADR-0002 allowed one writer).

## Decision

Keep orders in PostgreSQL 16. orders/db.py is the only module that talks to the database. Every schema change is a new numbered file under orders/migrations; a migration is never edited after it is merged.

## Consequences

Concurrent writers and backups come from the database. A column change needs a migration in the same change.
