---
type: decision
id: ADR-0006
title: Cache product prices in process memory
status: deprecated
date: 2023-04-03
paths: orders/pricing.py
subjects: caching
description: Prices were cached in a dictionary of the process; the cache was removed.
---

# ADR-0006: Cache product prices in process memory

## Context

The price service was slow.

## Decision

Keep the prices read in a dictionary of the process for the life of the process.

## Consequences

Instances showed different prices after an update. Deprecated: the price service became fast enough and the cache was removed; no decision replaces it.
