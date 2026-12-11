---
type: decision
id: ADR-0009
title: Authenticate callers with short-lived OIDC tokens
status: accepted
date: 2024-07-01
supersedes: ADR-0004
paths: orders/auth.py
subjects: auth
description: Callers send an OIDC access token of at most one hour; the service checks issuer, audience and expiry.
---

# ADR-0009: Authenticate callers with short-lived OIDC tokens

## Context

Fixed keys (ADR-0004) never expired and could not be traced to a caller.

## Decision

Callers send a bearer token from the company identity provider, valid for at most one hour. orders/auth.py checks the signature, issuer, audience and expiry; the issuer and audience come from the environment. The service stores no key and no password.

## Consequences

A leaked token expires within the hour. A second identity provider is a list of issuers, not a new mechanism.
