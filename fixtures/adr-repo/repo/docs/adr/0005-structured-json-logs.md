---
type: decision
id: ADR-0005
title: Log in structured JSON
status: accepted
date: 2023-03-13
paths: orders/logging_setup.py
subjects: logging
description: One JSON object per log line with time, level, message and the order id when there is one.
---

# ADR-0005: Log in structured JSON

## Context

Free-text logs could not be searched by order.

## Decision

orders/logging_setup.py formats every log record as one JSON object with the members time, level, message and, when known, order_id. No token or personal data is logged.

## Consequences

Log search works by field. A new log line adds fields, never free text with values in it.
