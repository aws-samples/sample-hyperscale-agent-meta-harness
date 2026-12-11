"""Order events through a transactional outbox."""

import json

INSERT_OUTBOX = "INSERT INTO outbox (kind, body) VALUES (%s, %s)"


def outbox_row(kind: str, order_id: str) -> tuple:
    """The outbox row of an event, written in the order's own transaction."""
    return kind, json.dumps({"order_id": order_id})
