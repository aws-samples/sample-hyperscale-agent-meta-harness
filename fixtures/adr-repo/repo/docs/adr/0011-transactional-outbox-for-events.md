---
type: decision
id: ADR-0011
title: Publish order events through a transactional outbox
status: accepted
date: 2024-09-09
paths: orders/events.py
subjects: events
description: An order event is written to an outbox table in the order's transaction and sent by a relay afterwards.
---

# ADR-0011: Publish order events through a transactional outbox

## Context

Events sent before the transaction committed described orders that did not exist.

## Decision

orders/events.py writes each event to the outbox table in the same transaction as the order change; a relay sends the rows and marks them sent. A send is retried; consumers handle an event twice.

## Consequences

No event without its order. Events arrive at least once, a little later.
