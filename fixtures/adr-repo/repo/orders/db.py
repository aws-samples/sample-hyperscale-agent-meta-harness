"""The only module that talks to the database: PostgreSQL 16, schema in orders/migrations."""

import os


def dsn() -> str:
    """The connection string from the environment; the service keeps no password."""
    return os.environ.get("ORDERS_DSN", "postgresql://orders@127.0.0.1:5432/orders")


INSERT_ORDER = "INSERT INTO orders (id, customer_id, total_cents) VALUES (%s, %s, %s)"
