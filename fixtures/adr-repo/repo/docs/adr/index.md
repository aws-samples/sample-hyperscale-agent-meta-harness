# Decision index

One line per record of this folder: read this file first, then open only the records that apply to the change.

| id | title | status | date | superseded-by | paths | summary |
| --- | --- | --- | --- | --- | --- | --- |
| ADR-0001 | Record architecture decisions | accepted | 2023-01-09 | - | docs/adr/ | Every decision that shapes the service is a numbered record in docs/adr with a front block and an index line. |
| ADR-0002 | Use SQLite for order storage | superseded | 2023-01-16 | ADR-0007 | orders/db.py | Orders were kept in one SQLite file beside the service. |
| ADR-0003 | Expose a REST API with JSON bodies | accepted | 2023-02-06 | - | orders/api.py | Callers use resource URLs and JSON bodies; errors are JSON objects with code and message. |
| ADR-0004 | Authenticate callers with static API keys | superseded | 2023-02-20 | ADR-0009 | orders/auth.py | Callers sent a fixed key per team from a list in the settings. |
| ADR-0005 | Log in structured JSON | accepted | 2023-03-13 | - | orders/logging_setup.py | One JSON object per log line with time, level, message and the order id when there is one. |
| ADR-0006 | Cache product prices in process memory | deprecated | 2023-04-03 | - | orders/pricing.py | Prices were cached in a dictionary of the process; the cache was removed. |
| ADR-0007 | Use PostgreSQL for order storage | accepted | 2024-05-14 | - | orders/db.py, orders/migrations/ | Orders live in PostgreSQL 16; schema changes are numbered SQL files under orders/migrations. |
| ADR-0008 | Version the API in the URL path | accepted | 2024-06-03 | - | orders/api.py | Every route starts with /v<N>; a breaking change adds the next version beside the old one. |
| ADR-0009 | Authenticate callers with short-lived OIDC tokens | accepted | 2024-07-01 | - | orders/auth.py | Callers send an OIDC access token of at most one hour; the service checks issuer, audience and expiry. |
| ADR-0010 | Keep money as integer cents | accepted | 2024-08-12 | - | orders/money.py, orders/pricing.py | Amounts are integers of the smallest currency unit; rounding is half to even, in orders/money.py only. |
| ADR-0011 | Publish order events through a transactional outbox | accepted | 2024-09-09 | - | orders/events.py | An order event is written to an outbox table in the order's transaction and sent by a relay afterwards. |
| ADR-0012 | Test against a real PostgreSQL in a container | accepted | 2024-10-21 | - | tests/ | Tests that touch storage run against PostgreSQL 16 in a throwaway container with trust authentication on 127.0.0.1. |
