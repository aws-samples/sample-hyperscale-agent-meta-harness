"""The HTTP API: JSON bodies, versioned routes."""

import json

ROUTES = {
    ("GET", "/v1/orders/{id}"): "get_order",
    ("POST", "/v1/orders"): "create_order",
}


def error(status: int, code: str, message: str) -> tuple:
    """An error answer: the HTTP status and a JSON object with code and message."""
    return status, json.dumps({"code": code, "message": message})
