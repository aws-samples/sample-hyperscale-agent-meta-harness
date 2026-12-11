---
type: decision
id: ADR-0003
title: Expose a REST API with JSON bodies
status: accepted
date: 2023-02-06
paths: orders/api.py
subjects: api
description: Callers use resource URLs and JSON bodies; errors are JSON objects with code and message.
---

# ADR-0003: Expose a REST API with JSON bodies

## Context

Three teams call the service from different languages.

## Decision

Expose resources (orders, order lines) over HTTP with JSON request and response bodies. An error answer is a JSON object with the members code and message and the matching HTTP status.

## Consequences

No client library is needed. A new endpoint follows the same error shape.
