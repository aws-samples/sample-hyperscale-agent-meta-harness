---
type: decision
id: ADR-0010
title: Keep money as integer cents
status: accepted
date: 2024-08-12
paths: orders/money.py, orders/pricing.py
subjects: money
description: Amounts are integers of the smallest currency unit; rounding is half to even, in orders/money.py only.
---

# ADR-0010: Keep money as integer cents

## Context

Floating-point totals were off by a cent.

## Decision

Every amount is an integer number of cents. orders/money.py holds the only rounding function (half to even); pricing and discounts call it and never round themselves.

## Consequences

Totals add up exactly. A new currency needs its number of minor units.
