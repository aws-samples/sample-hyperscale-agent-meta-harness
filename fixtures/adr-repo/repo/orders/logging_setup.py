"""Structured JSON logs: one object per line."""

import json
import logging
import time


class JsonFormatter(logging.Formatter):
    def format(self, record: logging.LogRecord) -> str:
        doc = {"time": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(record.created)), "level": record.levelname, "message": record.getMessage()}
        if getattr(record, "order_id", None):
            doc["order_id"] = record.order_id
        return json.dumps(doc)
