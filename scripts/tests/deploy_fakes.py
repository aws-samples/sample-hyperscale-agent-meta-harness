"""Shared fake controls for deploy and deployment-preflight tests."""

from __future__ import annotations

import hashlib
import re
import json
import os
import subprocess  # nosec B404: the fakes build CompletedProcess answers and start no program
import time
from pathlib import Path


TEST_ACCOUNT = f"{int.from_bytes(hashlib.sha256(b'preflight-account').digest()[:8], 'big') % 10**12:012d}"
TEST_OTHER_ACCOUNT = f"{(int(TEST_ACCOUNT) + 1) % 10**12:012d}"


class FakeAwsRecorder:
    """A subprocess.run replacement that records and answers approved preflight reads. Issue 551: it also answers the readiness reads (the role Admin,
    the CDK bootstrap version, the Bedrock read of the default model) and the closed local command `docker info`: any argv whose second word is `info`
    and whose program is named `docker` or ends in `/docker` or `-docker` (an answering daemon unless `responses` holds another answer for ("docker", "info"))."""

    def __init__(self, responses: dict[tuple[str, str], object] | None = None) -> None:
        self.responses = responses or {}
        self.calls: list[dict[str, object]] = []

    def __call__(self, argv: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        self.calls.append({"argv": list(argv), **kwargs})
        program = os.path.basename(argv[0])
        docker = (program == "docker" or program.endswith("-docker")) and list(argv[1:]) == ["info"]
        pair = ("docker", "info") if docker else (argv[1], argv[2])
        response = self.responses.get(pair)
        if isinstance(response, BaseException):
            raise response
        if isinstance(response, subprocess.CompletedProcess):
            return response
        if docker:
            return subprocess.CompletedProcess(argv, 0, None, None)  # nosemgrep: dangerous-subprocess-use-audit -- builds the result object of a stand-in; it starts no process
        defaults = {
            ("sts", "get-caller-identity"): {"Account": TEST_ACCOUNT},
            ("ec2", "describe-availability-zones"): {
                "AvailabilityZones": [{"ZoneName": "us-east-1a", "ZoneId": "use1-az1"}]
            },
            ("ec2", "describe-vpcs"): {"Vpcs": []},
            ("iam", "get-role"): {"Role": {"RoleName": "Admin"}},
            ("ssm", "get-parameter"): {"Parameter": {"Name": "/cdk-bootstrap/hnb659fds/version", "Value": "99"}},
            ("bedrock", "get-inference-profile"): {"inferenceProfileId": _arg(argv, "--inference-profile-identifier"), "status": "ACTIVE"},
            ("bedrock", "get-foundation-model"): {"modelDetails": {"modelId": _arg(argv, "--model-identifier"), "modelLifecycle": {"status": "ACTIVE"}}},
        }
        return subprocess.CompletedProcess(argv, 0, json.dumps(response if response is not None else defaults[pair]), "")


def _arg(argv: list[str], flag: str) -> str | None:
    """The value after `flag` in `argv`, or None."""
    return argv[argv.index(flag) + 1] if flag in argv[:-1] else None


def apply_fake_aws_control(pair: tuple[str, str], arguments: list[str] | None = None) -> subprocess.CompletedProcess[str] | None:
    """Apply pair-scoped dispatcher controls used by script-based deploy tests."""
    arguments = arguments or []
    stack = os.environ.get("FAKE_AWS_RESPONSE_STACK")
    if stack and ("--stack-name" not in arguments or arguments[arguments.index("--stack-name") + 1] != stack):
        return None
    secret = os.environ.get("FAKE_AWS_STDERR", "")
    seeded_stdout = os.environ.get("FAKE_AWS_STDOUT", "")
    selected = tuple(os.environ.get("FAKE_AWS_RESPONSE_PAIR", "").split())
    if selected == pair:
        mode = os.environ.get("FAKE_AWS_RESPONSE_MODE", "")
        if mode == "denied":
            return subprocess.CompletedProcess([], 254, seeded_stdout, "AccessDenied " + secret)
        if mode == "nonzero":
            return subprocess.CompletedProcess([], 3, seeded_stdout, "failed " + secret)
        if mode == "empty":
            return subprocess.CompletedProcess([], 0, "", "")
        if mode == "malformed-json":
            return subprocess.CompletedProcess([], 0, "{", "")
        if mode == "malformed-shape":
            return subprocess.CompletedProcess([], 0, '{"unexpected": []}', "")
        if mode in ("multiple-stacks", "duplicate-output-keys"):
            region = arguments[arguments.index("--region") + 1]
            endpoint = f"https://abc123.execute-api.{region}.amazonaws.com/direct"
            rows = [{"OutputKey": "V1ApiUrl", "OutputValue": endpoint}]
            stacks = [{"Outputs": rows}]
            if mode == "multiple-stacks":
                stacks.append({"Outputs": []})
            else:
                rows.append({"OutputKey": "V1ApiUrl", "OutputValue": endpoint})
            return subprocess.CompletedProcess([], 0, json.dumps({"Stacks": stacks}), "")
    delayed = tuple(os.environ.get("FAKE_AWS_DELAY_PAIR", "").split())
    if delayed == pair:
        time.sleep(float(os.environ.get("FAKE_AWS_DELAY_S", "0")))
    return None


def write_control_endpoint(body: dict, region: str, stage: str = "direct") -> None:
    """Add the fake control stack endpoint of `stage` unless a test selects another producer value."""
    if os.environ.get("FAKE_NO_V1_API_URL") == "1":
        return
    value = os.environ.get("FAKE_V1_API_URL")
    if value is None:
        value = "not-an-endpoint" if os.environ.get("FAKE_MALFORMED_V1_API_URL") == "1" else (
            f"https://abc123.execute-api.{region}.amazonaws.com/{stage}"
        )
    body.setdefault("outputs", {})["V1ApiUrl"] = value


def selected_region(root: Path, profile: str) -> str:
    """Read the selected Region from the fake deploy's accounts file."""
    path = Path(os.environ.get("HAMH_ACCOUNTS_FILE") or root / "accounts.json")
    document = json.loads(path.read_text(encoding="utf-8"))
    return next(entry["region"] for entry in document["accounts"] if entry["profile"] == profile)


# ---- issue 1329, part c: the conditions of the DynamoDB writes of the deploy lock item, as the stand-ins of the AWS CLI judge them -----------------------

_COND_TOKEN = re.compile(r"\s*(attribute_not_exists|attribute_exists|\(|\)|<>|<=|>=|=|<|>|AND\b|OR\b|NOT\b|:[A-Za-z0-9_]+|[A-Za-z_][A-Za-z0-9_]*|,)")


def _attribute_value(av: dict):
    """An attribute value of DynamoDB JSON as a comparable Python value: a number for N, the text for S."""
    if "N" in av:
        return float(av["N"])
    if "S" in av:
        return av["S"]
    raise ValueError(f"the stand-in compares N and S only, not {sorted(av)}")


def condition_holds(expr: str, item: dict | None, values: dict) -> bool:
    """Whether the ConditionExpression `expr` holds for `item` (None: no item) with the ExpressionAttributeValues `values`. It reads what the lock item's
    writers send: attribute_not_exists(name), attribute_exists(name), name <op> :value with = <> < <= > >=, AND, OR, NOT and parentheses, with AND before OR.
    A comparison with an attribute the item lacks is false, as in DynamoDB. A form it cannot read raises ValueError, so a changed condition fails a test."""
    toks, pos = [], 0
    while pos < len(expr):
        m = _COND_TOKEN.match(expr, pos)
        if not m:
            if expr[pos:].strip() == "":
                break
            raise ValueError(f"the stand-in cannot read the condition {expr!r} at {pos}")
        toks.append(m.group(1))
        pos = m.end()
    item = item or {}
    at = [0]

    def peek():
        return toks[at[0]] if at[0] < len(toks) else None

    def take(want=None):
        tok = peek()
        if tok is None or (want is not None and tok != want):
            raise ValueError(f"the stand-in cannot read the condition {expr!r}: expected {want}, found {tok}")
        at[0] += 1
        return tok

    def primary() -> bool:
        tok = peek()
        if tok == "(":
            take("(")
            v = disjunction()
            take(")")
            return v
        if tok == "NOT":
            take("NOT")
            return not primary()
        if tok in ("attribute_not_exists", "attribute_exists"):
            take()
            take("(")
            name = take()
            take(")")
            return (name in item) == (tok == "attribute_exists")
        name, op, ref = take(), take(), take()
        if not ref.startswith(":") or ref not in values:
            raise ValueError(f"the condition {expr!r} names the value {ref}, which the call does not send")
        if name not in item:
            return False
        a, b = _attribute_value(item[name]), _attribute_value(values[ref])
        if type(a) is not type(b):
            return False
        return {"=": a == b, "<>": a != b, "<": a < b, "<=": a <= b, ">": a > b, ">=": a >= b}[op]

    def conjunction() -> bool:
        v = primary()
        while peek() == "AND":
            take("AND")
            w = primary()
            v = v and w
        return v

    def disjunction() -> bool:
        v = conjunction()
        while peek() == "OR":
            take("OR")
            w = conjunction()
            v = v or w
        return v

    result = disjunction()
    if peek() is not None:
        raise ValueError(f"the stand-in cannot read the condition {expr!r}: {peek()} is left over")
    return result
