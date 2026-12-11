---
type: decision
id: ADR-0008
title: Version the API in the URL path
status: accepted
date: 2024-06-03
paths: orders/api.py
subjects: api, versioning
description: Every route starts with /v<N>; a breaking change adds the next version beside the old one.
---

# ADR-0008: Version the API in the URL path

## Context

A changed response broke a caller that could not deploy at once.

## Decision

Every route starts with /v1 (then /v2 ...). A breaking change of a route adds it under the next version; the old version stays for six months.

## Consequences

Callers move when they are ready. Two versions of a route exist for a while.
