---
type: decision
id: ADR-0001
title: Record architecture decisions
status: accepted
date: 2023-01-09
paths: docs/adr/
subjects: adr
description: Every decision that shapes the service is a numbered record in docs/adr with a front block and an index line.
---

# ADR-0001: Record architecture decisions

## Context

Decisions were made in chat and forgotten; new engineers could not find why the service looks as it does.

## Decision

Write one Markdown record per decision under docs/adr, numbered ADR-NNNN, with a front block (id, title, status, date, paths, subjects, description) and one line in docs/adr/index.md. A record is never deleted: a later record supersedes it, or it is marked deprecated.

## Consequences

The index stays short enough to read first. A change that alters a decision adds a record in the same change.
