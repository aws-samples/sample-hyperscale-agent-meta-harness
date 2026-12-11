---
type: decision
id: ADR-0004
title: Authenticate callers with static API keys
status: superseded
date: 2023-02-20
superseded-by: ADR-0009
paths: orders/auth.py
subjects: auth
description: Callers sent a fixed key per team from a list in the settings.
---

# ADR-0004: Authenticate callers with static API keys

## Context

Only internal teams called the service.

## Decision

Each calling team got one fixed key; the settings listed the accepted keys and orders/auth.py compared the header with them.

## Consequences

Keys never expired and leaked into logs. Superseded by ADR-0009, which replaces them with short-lived tokens.
