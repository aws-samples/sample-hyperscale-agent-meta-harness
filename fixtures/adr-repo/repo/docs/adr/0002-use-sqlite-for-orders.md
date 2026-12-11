---
type: decision
id: ADR-0002
title: Use SQLite for order storage
status: superseded
date: 2023-01-16
superseded-by: ADR-0007
paths: orders/db.py
subjects: storage
description: Orders were kept in one SQLite file beside the service.
---

# ADR-0002: Use SQLite for order storage

## Context

The first version ran on one machine and needed no server.

## Decision

Keep orders in a SQLite file opened by orders/db.py.

## Consequences

Simple to run; no concurrent writers and no backups beyond copying the file. Superseded by ADR-0007 when the service moved to several instances.
