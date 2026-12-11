"""Caller authentication with short-lived OIDC access tokens."""

import os
import time

MAX_LIFETIME_S = 3600


def accepted(claims: dict, now=None) -> bool:
    """Whether the claims of a token whose signature was checked pass issuer, audience and expiry."""
    now = time.time() if now is None else now
    issuers = [i for i in os.environ.get("ORDERS_OIDC_ISSUERS", "").split(",") if i]
    audience = os.environ.get("ORDERS_OIDC_AUDIENCE", "orders")
    return (claims.get("iss") in issuers and claims.get("aud") == audience
            and now < claims.get("exp", 0) <= now + MAX_LIFETIME_S)
