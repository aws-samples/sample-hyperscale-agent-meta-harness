#!/usr/bin/env python3
"""Read-only deployment preflight for stage ``direct``.

Registration validates the full check composition, but never grants operation authority.
"""

from __future__ import annotations

import ipaddress
import dataclasses
import json
import math
import os
import re
import subprocess  # nosec B404: one closed, argument-list-only AWS read boundary and one closed local command boundary
import sys
from dataclasses import dataclass
from pathlib import Path
from types import MappingProxyType
from typing import Callable, Literal, Mapping, Sequence, TypeAlias

import aws_target

JsonScalar: TypeAlias = None | bool | int | float | str
FrozenJson: TypeAlias = JsonScalar | tuple["FrozenJson", ...] | Mapping[str, "FrozenJson"]
READ_TIMEOUT_S = 30
PROJECT = "hyperscale-agent-meta-harness"
# The default VPC range of a stage (infra/lib/config.ts DEFAULT_VPC_CIDR; scripts/tests/test_deploy_direct.py pins the two together). Issue 1168 review, finding 2:
# the setting VPC_SETTING names another range, a private range of /16 to /24 written as its network address (`vpc_cidr_ok`; the row of
# scripts/lib/stage-settings.tsv holds the same rule as a pattern), so a second stage of the account takes a range that overlaps no other VPC.
VPC_CIDR = "10.50.0.0/16"
VPC_SETTING = "HAMH_VPC_CIDR"
PRIVATE_RANGES = tuple(ipaddress.ip_network(n) for n in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"))
_VPC_CIDR_FORM = re.compile(r"(0|[1-9][0-9]{0,2})[.](0|[1-9][0-9]{0,2})[.](0|[1-9][0-9]{0,2})[.](0|[1-9][0-9]{0,2})/(1[6-9]|2[0-4])")


def vpc_cidr_ok(value: str) -> bool:
    """Whether `value` is a VPC range a stage takes: an IPv4 network address without leading zeros in a private range, with a prefix of /16 to /24."""
    m = _VPC_CIDR_FORM.fullmatch(value)
    if not m or any(int(g) > 255 for g in m.groups()[:4]):
        return False
    try:
        network = ipaddress.ip_network(value, strict=True)
    except ValueError:
        return False
    return any(network.subnet_of(p) for p in PRIVATE_RANGES)


def owned_vpc_ranges(doc: object, owned_tags: Mapping[str, str]) -> tuple[tuple[str, str], ...] | None:
    """(VPC id, range) of every VPC that carries the stage's own tags, the stage's own VPC; None for an answer of another shape."""
    if not isinstance(doc, Mapping) or not isinstance(doc.get("Vpcs"), (list, tuple)):
        return None
    own: list[tuple[str, str]] = []
    for vpc in doc["Vpcs"]:
        if not isinstance(vpc, Mapping) or not isinstance(vpc.get("Tags", ()), (list, tuple)):
            return None
        tags = {t.get("Key"): t.get("Value") for t in vpc.get("Tags", ()) if isinstance(t, Mapping)}
        if all(tags.get(k) == v for k, v in owned_tags.items()) and isinstance(vpc.get("VpcId"), str) and isinstance(vpc.get("CidrBlock"), str):
            own.append((vpc["VpcId"], vpc["CidrBlock"]))
    return tuple(own)


def wanted_vpc_cidr(setting: str, own: Sequence[tuple[str, str]]) -> str:
    """The range a deploy of the stage checks and builds: the setting (`default` is VPC_CIDR), else the range of the stage's own VPC, else VPC_CIDR."""
    if setting:
        return VPC_CIDR if setting == "default" else setting
    ranges = [cidr for _vpc, cidr in own]
    if not ranges:
        return VPC_CIDR
    return VPC_CIDR if VPC_CIDR in ranges else sorted(ranges)[0]


def vpc_setting(environment: Mapping[str, str]) -> str:
    """The trimmed value of VPC_SETTING in `environment` (the earlier spelling counts); `default` or a range vpc_cidr_ok takes, else a TargetError."""
    word = aws_target.env_get(VPC_SETTING, environment).strip(" \t\n\r\f\v")
    if word and word != "default" and not vpc_cidr_ok(word):
        raise aws_target.TargetError(f"{VPC_SETTING}={word!r} is not a private range of /16 to /24 written as its network address")
    return word


@dataclass(frozen=True)
class Context:
    stage: str
    region: str
    # The AWS CLI profile of every AWS read (AWS_PROFILE): the selected entry's, or the value of `--profile` (issue 1425), which changes nothing else.
    profile: str
    expected_account: str
    expected_azs: tuple[tuple[str, str], ...]
    wanted_cidr: str
    owned_tags: tuple[tuple[str, str], ...]
    # The operator the selected entry names, or None: the deploy refuses another caller of the account (reason=caller), so the preflight does too.
    operator: aws_target.Operator | None = None
    # Issue 1168 review, finding 2: the value of VPC_SETTING ("" when unset). The range checked is `wanted_vpc_cidr` of it and of the stage's own VPC.
    vpc_setting: str = ""
    # Issue 551: the stage's default model (`_stage_default_model`), that of its default engine: the entry's `defaultModel`, else the catalog default, or for
    # an entry whose `defaultEngine` is opencode its `opencodeDefaultModel`, else OpenCode's catalog default; None when the catalog is unreadable.
    default_model: str | None = None
    # Issue 551: the reason the default model gets no read, or "" when it gets one (`model_problem`).
    model_problem: str = ""


@dataclass(frozen=True)
class ReadSpec:
    read_id: str
    service: str
    operation: str
    arguments: Callable[[Context], tuple[str, ...]]


@dataclass(frozen=True)
class LocalSpec:
    """Issue 551: one command of the machine itself (not AWS), from the closed list LOCAL_COMMANDS: `program` is replaced by its path at launch."""
    read_id: str
    program: str
    arguments: tuple[str, ...]


@dataclass(frozen=True)
class ReadResult:
    read_id: str
    state: Literal["OK", "UNKNOWN"]
    reason_code: str
    document: Mapping[str, FrozenJson] | None


@dataclass(frozen=True)
class CheckResult:
    check_id: str
    state: Literal["PASS", "FAIL", "UNKNOWN"]
    reason_code: str
    facts: Mapping[str, FrozenJson]


@dataclass(frozen=True)
class CheckSpec:
    check_id: str
    read_ids: tuple[str, ...]
    evaluate: Callable[[Context, Mapping[str, ReadResult]], CheckResult]
    halt_on_nonpass: bool = False


@dataclass(frozen=True)
class BoundRead:
    spec: ReadSpec
    service_arguments: tuple[str, ...]


@dataclass(frozen=True)
class Registration:
    reads: tuple[BoundRead, ...]
    checks: tuple[CheckSpec, ...]
    common_count: int
    # Issue 551: the local commands (LocalSpec) the checks may read, each on the closed list LOCAL_COMMANDS.
    local: tuple[LocalSpec, ...] = ()


def _reject_json_constant(_value: str) -> object:
    raise ValueError("JSON constant is not supported")


def _finite_json_float(value: str) -> float:
    number = float(value)
    if not math.isfinite(number):
        raise ValueError("JSON number must be finite")
    return number


def _freeze(value: object) -> FrozenJson:
    if isinstance(value, float) and not math.isfinite(value):
        raise ValueError("JSON number must be finite")
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if isinstance(value, (list, tuple)):
        return tuple(_freeze(item) for item in value)
    if isinstance(value, dict) and all(isinstance(key, str) for key in value):
        return MappingProxyType({key: _freeze(item) for key, item in value.items()})
    raise ValueError("JSON value has an unsupported shape")


def _facts(**values: object) -> Mapping[str, FrozenJson]:
    return MappingProxyType({key: _freeze(value) for key, value in values.items()})


def _read_document(result: ReadResult) -> object:
    return result.document if result.state == "OK" else None


def evaluate_account(doc: object, expected_account: str) -> CheckResult:
    if not isinstance(doc, Mapping):
        return CheckResult("CALLER_ACCOUNT", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    account = doc.get("Account")
    if not isinstance(account, str) or not re.fullmatch(r"[0-9]{12}", account):
        return CheckResult("CALLER_ACCOUNT", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    if account != expected_account:
        return CheckResult("CALLER_ACCOUNT", "FAIL", "ACCOUNT_MISMATCH", _facts())
    return CheckResult("CALLER_ACCOUNT", "PASS", "ACCOUNT_MATCH", _facts(account=account))


def evaluate_az_mapping(doc: object, expected: Sequence[tuple[str, str]]) -> CheckResult:
    names = [name for name, _ in expected]
    if len(names) != len(set(names)) or not names or any(not isinstance(name, str) or not isinstance(zone_id, str)
                                                         for name, zone_id in expected):
        return CheckResult("AZ_MAPPING", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    if not isinstance(doc, Mapping) or not isinstance(doc.get("AvailabilityZones"), (list, tuple)):
        return CheckResult("AZ_MAPPING", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    rows = doc["AvailabilityZones"]
    found: dict[str, str] = {}
    for row in rows:
        if not isinstance(row, Mapping):
            return CheckResult("AZ_MAPPING", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
        name, zone_id = row.get("ZoneName"), row.get("ZoneId")
        if not isinstance(name, str) or not isinstance(zone_id, str) or name in found:
            return CheckResult("AZ_MAPPING", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
        found[name] = zone_id
    if len(rows) != len(expected) or set(found) != set(names):
        return CheckResult("AZ_MAPPING", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    mapping = tuple((name, found[name]) for name in names)
    if mapping != tuple(expected):
        return CheckResult("AZ_MAPPING", "FAIL", "AZ_MAPPING_MISMATCH", _facts())
    return CheckResult("AZ_MAPPING", "PASS", "AZ_MAPPING_MATCH", _facts(mapping=mapping))


def vpc_overlap_details(
    doc: object,
    wanted_cidr: str,
) -> tuple[str, tuple[tuple[str, str, tuple[tuple[str, str], ...]], ...]] | None:
    """Validate every VPC row and return overlapping blocks without printing them."""
    try:
        wanted = ipaddress.ip_network(wanted_cidr, strict=False)
    except (TypeError, ValueError):
        return None
    if not isinstance(doc, Mapping) or not isinstance(doc.get("Vpcs"), (list, tuple)):
        return None
    overlaps: list[tuple[str, str, tuple[tuple[str, str], ...]]] = []
    for vpc in doc["Vpcs"]:
        if not isinstance(vpc, Mapping):
            return None
        tags_raw = vpc.get("Tags", ())
        associations = vpc.get("CidrBlockAssociationSet", ())
        if not isinstance(tags_raw, (list, tuple)) or not isinstance(associations, (list, tuple)):
            return None
        tags: dict[str, str] = {}
        for tag in tags_raw:
            if not isinstance(tag, Mapping) or not isinstance(tag.get("Key"), str) or not isinstance(tag.get("Value"), str):
                return None
            tags[tag["Key"]] = tag["Value"]
        vpc_id, primary = vpc.get("VpcId"), vpc.get("CidrBlock")
        if not isinstance(vpc_id, str) or not isinstance(primary, str):
            return None
        cidrs: list[str] = [primary]
        for association in associations:
            if not isinstance(association, Mapping) or not isinstance(association.get("CidrBlock"), str):
                return None
            cidrs.append(association["CidrBlock"])
        try:
            networks = tuple(
                (cidr, ipaddress.ip_network(cidr, strict=False))
                for cidr in dict.fromkeys(cidrs)
            )
        except (TypeError, ValueError):
            return None
        frozen_tags = tuple(sorted(tags.items()))
        overlaps.extend((vpc_id, cidr, frozen_tags) for cidr, network in networks if network.overlaps(wanted))
    return str(wanted), tuple(overlaps)


def evaluate_vpc_overlap(doc: object, wanted_cidr: str, owned_tags: Mapping[str, str]) -> CheckResult:
    details = vpc_overlap_details(doc, wanted_cidr)
    if details is None:
        return CheckResult("VPC_OVERLAP", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    wanted, overlaps = details
    foreign = tuple(
        (vpc_id, cidr)
        for vpc_id, cidr, tags in overlaps
        if not all(dict(tags).get(key) == value for key, value in owned_tags.items())
    )
    if foreign:
        return CheckResult("VPC_OVERLAP", "FAIL", "VPC_OVERLAP", _facts(cidr=wanted, overlap_count=len(foreign)))
    return CheckResult("VPC_OVERLAP", "PASS", "VPC_CLEAR", _facts(cidr=wanted, overlaps=()))


def _account_check(context: Context, reads: Mapping[str, ReadResult]) -> CheckResult:
    result = reads["caller-identity"]
    if result.state != "OK":
        return CheckResult("CALLER_ACCOUNT", "UNKNOWN", result.reason_code, _facts())
    document = _read_document(result)
    checked = evaluate_account(document, context.expected_account)
    if checked.state != "PASS" or context.operator is None:
        return checked
    # The deploy's caller rule (deploy.py check_account, aws_target.operator_may_deploy): the entry's operator or the setup runner role of the account.
    arn = document.get("Arn") if isinstance(document, Mapping) else None
    if not isinstance(arn, str) or not aws_target.operator_may_deploy(context.expected_account, context.operator, arn):
        return CheckResult("CALLER_ACCOUNT", "FAIL", "CALLER_NOT_OPERATOR", checked.facts)
    return checked


def _az_check(context: Context, reads: Mapping[str, ReadResult]) -> CheckResult:
    result = reads["direct-azs"]
    if result.state != "OK":
        return CheckResult("AZ_MAPPING", "UNKNOWN", result.reason_code, _facts())
    return evaluate_az_mapping(_read_document(result), context.expected_azs)


def _vpc_check(context: Context, reads: Mapping[str, ReadResult]) -> CheckResult:
    result = reads["vpcs"]
    if result.state != "OK":
        return CheckResult("VPC_OVERLAP", "UNKNOWN", result.reason_code, _facts())
    document = _read_document(result)
    own = owned_vpc_ranges(document, dict(context.owned_tags))
    if own is None:
        return CheckResult("VPC_OVERLAP", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    wanted = wanted_vpc_cidr(context.vpc_setting, own)
    if own and wanted not in [cidr for _vpc, cidr in own]:
        # A deployed stage keeps the range of its VPC: another range would replace its network (deploy.py refuses the same with reason vpc-cidr).
        return CheckResult("VPC_OVERLAP", "FAIL", "VPC_RANGE_CHANGED", _facts(cidr=wanted))
    return evaluate_vpc_overlap(document, wanted, dict(context.owned_tags))


# ---- Issue 551: the readiness checks after the common ones ------------------------------------------------------------------------------------------------
# Issue 1424: the Regions the CDK app deploys a stage in, a copy of DEPLOYABLE_REGIONS of infra/lib/stacks/network.ts.
DEPLOYABLE_REGIONS = ("us-east-1", "us-west-2")
# The role a stage trusts when its entry names no operator (infra/lib/config.ts OPERATOR_PRINCIPALS: the sessions of the IAM role Admin).
ADMIN_ROLE = "Admin"
# The SSM parameter of the CDK bootstrap version and the minimum the deploy needs (scripts/lib/deploy.py BOOTSTRAP_PARAM and read_min_bootstrap, which this
# module cannot import, because deploy.py imports it; scripts/tests/test_i551_preflight.py holds the two equal).
BOOTSTRAP_PARAM = "/cdk-bootstrap/hnb659fds/version"
BOOTSTRAP_MIN_FILE = Path(__file__).resolve().parent / "bootstrap-min-version.txt"
# The model list the product compiles in (infra/lib/config.ts MODELS_URL); the stage's default model is a selectable row of the default engine.
MODELS_FILE = Path(__file__).resolve().parents[2] / "engine" / "catalog" / "models.json"
# The prefixes of a Bedrock inference-profile id; any other id without a slash is a foundation-model id; an id with a slash (aws-mantle/...) is another route.
PROFILE_PREFIXES = ("us.", "global.", "eu.", "apac.")
# The engine id of an entry's `defaultEngine` whose runs default to OpenCode (infra/lib/config.ts STAGE_DEFAULT_ENGINES); its rows in the catalog carry it.
OPENCODE_ENGINE = "opencode"


def read_min_bootstrap(path: Path | None = None) -> int:
    """The one positive integer line of scripts/lib/bootstrap-min-version.txt, as deploy.py reads it; anything else is a ValueError."""
    text = (path or BOOTSTRAP_MIN_FILE).read_text(encoding="utf-8")
    if not re.fullmatch(r"[1-9][0-9]*\n?", text):
        raise ValueError("bootstrap-min-version.txt must hold one positive integer line")
    return int(text)


def _selectable_rows(path: Path, engine: str | None = None) -> list[Mapping[str, object]]:
    """The rows of one engine with a smoke record: `engine` None takes the rows of the default engine (no `engine`), as infra/lib/config.ts
    selectableDefaultModels takes them; OPENCODE_ENGINE takes OpenCode's rows, as selectableOpencodeDefaultModels does."""
    doc = json.loads(path.read_text(encoding="utf-8"), parse_constant=_reject_json_constant)
    rows = doc.get("models") if isinstance(doc, dict) else None
    if not isinstance(rows, list):
        raise ValueError("the catalog has no models list")
    return [r for r in rows if isinstance(r, dict) and r.get("engine") == engine and ("engine" in r) == (engine is not None)
            and isinstance(r.get("id"), str) and isinstance(r.get("smokeRecordId"), str) and r["smokeRecordId"].strip()]


def _entry_of(environment: Mapping[str, str], target: aws_target.Target) -> Mapping[str, object]:
    """The selected entry as the account file holds it, or {}. aws_target.Target does not carry `defaultModel`, `defaultEngine` or `opencodeDefaultModel`,
    so the entry is read again from the same file: the one entry whose profile, account, Region and role are the target's (aws_target.select has already
    checked the file and found the entry; an entry the second read does not find names none of the three)."""
    doc = json.loads(aws_target.accounts_path(environment).read_text(encoding="utf-8"))
    entries = doc.get("accounts") if isinstance(doc, dict) else None
    want = (target.profile, target.account, target.region, target.role)
    return next((e for e in entries or () if isinstance(e, dict)
                 and (e.get("profile"), e.get("account"), e.get("region"), e.get("role")) == want), {})


def _stage_default_model(entry: Mapping[str, object]) -> tuple[str | None, str]:
    """(model, problem) of the stage's default engine (infra/lib/config.ts): an entry whose `defaultEngine` is `opencode` runs OpenCode by default, so its
    model is the entry's `opencodeDefaultModel`, else OpenCode's catalog default; any other entry's is the entry's `defaultModel`, else the catalog default.
    The id of the other engine, when the entry sets it, is checked against that engine's own list first: the CDK app refuses an off-list `defaultModel`
    and an off-list `opencodeDefaultModel` at synth whatever the default engine is, so such an entry fails here too (MODEL_NOT_LISTED) and gets no read."""
    opencode = entry.get("defaultEngine") == OPENCODE_ENGINE
    other, other_engine = ("defaultModel", None) if opencode else ("opencodeDefaultModel", OPENCODE_ENGINE)
    if entry.get(other) is not None:
        _model, problem = default_model_of(entry.get(other), engine=other_engine)
        if problem in ("CATALOG_UNREADABLE", "MODEL_NOT_LISTED"):
            return None, problem
    if opencode:
        return default_model_of(entry.get("opencodeDefaultModel"), engine=OPENCODE_ENGINE)
    return default_model_of(entry.get("defaultModel"))


def default_model_of(named: object, catalog: Path | None = None, *, engine: str | None = None) -> tuple[str | None, str]:
    """(model, problem) for the stage's default model: `named` (the entry's `defaultModel`) when it is set, else the catalog row with `default: true`.
    `engine` None takes the rows of the default engine; OPENCODE_ENGINE takes OpenCode's rows (`named` is then the entry's `opencodeDefaultModel`).
    The problem is "" when the model gets a Bedrock read, else the reason of DEFAULT_MODEL: CATALOG_UNREADABLE, MODEL_NOT_LISTED (not a selectable row, as the
    CDK app refuses it) or MODEL_ROUTE_UNCHECKED (an id of another route, which the Bedrock control plane does not describe)."""
    try:
        rows = _selectable_rows(catalog or MODELS_FILE, engine)
    except (OSError, ValueError, TypeError, AttributeError):
        return None, "CATALOG_UNREADABLE"
    ids = [r["id"] for r in rows]
    if named is None:
        defaults = [r["id"] for r in rows if r.get("default") is True]
        if len(defaults) != 1:
            return None, "CATALOG_UNREADABLE"
        model = defaults[0]
    elif not isinstance(named, str) or named not in ids:
        return None, "MODEL_NOT_LISTED"
    else:
        model = named
    if "/" in model or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.:_-]{0,199}", model):
        return model, "MODEL_ROUTE_UNCHECKED"
    return model, ""


def _model_read(context: Context) -> tuple[str, tuple[str, ...]] | None:
    """(operation, arguments) of the Bedrock read of the default model, or None when it gets none (no model, a problem, an id of another route)."""
    model = context.default_model
    if context.model_problem or not model or "/" in model:
        return None
    if model.startswith(PROFILE_PREFIXES):
        return "get-inference-profile", ("--inference-profile-identifier", model)
    return "get-foundation-model", ("--model-identifier", model)


def _region_check(context: Context, _reads: Mapping[str, ReadResult]) -> CheckResult:
    """Issue 1424: the stage Region against DEPLOYABLE_REGIONS, with no read; the CDK app refuses any other Region at synth."""
    if context.region in DEPLOYABLE_REGIONS:
        return CheckResult("DEPLOY_REGION", "PASS", "REGION_DEPLOYABLE", _facts())
    return CheckResult("DEPLOY_REGION", "FAIL", "REGION_NOT_DEPLOYABLE", _facts())


def _admin_check(context: Context, reads: Mapping[str, ReadResult]) -> CheckResult:
    if context.operator is not None:
        # The stage trusts the operator the entry names, and CALLER_ACCOUNT has checked the caller against it: no IAM read.
        return CheckResult("ADMIN_ROLE", "PASS", "OPERATOR_NAMED", _facts())
    result = reads["admin-role"]
    if result.state != "OK":
        if result.reason_code == "NOT_FOUND":
            return CheckResult("ADMIN_ROLE", "FAIL", "ADMIN_ROLE_MISSING", _facts())
        return CheckResult("ADMIN_ROLE", "UNKNOWN", result.reason_code, _facts())
    role = result.document.get("Role") if result.document is not None else None
    if not isinstance(role, Mapping) or role.get("RoleName") != ADMIN_ROLE:
        return CheckResult("ADMIN_ROLE", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    return CheckResult("ADMIN_ROLE", "PASS", "ADMIN_ROLE_PRESENT", _facts())


def _bootstrap_check(_context: Context, reads: Mapping[str, ReadResult]) -> CheckResult:
    result = reads["cdk-bootstrap"]
    if result.state != "OK":
        if result.reason_code == "NOT_FOUND":
            # deploy.py check_bootstrap: an account and Region with no bootstrap get one from the deploy.
            return CheckResult("CDK_BOOTSTRAP", "PASS", "BOOTSTRAP_MISSING", _facts())
        return CheckResult("CDK_BOOTSTRAP", "UNKNOWN", result.reason_code, _facts())
    parameter = result.document.get("Parameter") if result.document is not None else None
    value = parameter.get("Value") if isinstance(parameter, Mapping) else None
    if not isinstance(value, str) or not re.fullmatch(r"[0-9]{1,6}", value):
        return CheckResult("CDK_BOOTSTRAP", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    try:
        need = read_min_bootstrap()
    except (OSError, ValueError):
        return CheckResult("CDK_BOOTSTRAP", "UNKNOWN", "INTERNAL_ERROR", _facts())
    if int(value) < need:
        return CheckResult("CDK_BOOTSTRAP", "FAIL", "BOOTSTRAP_OUTDATED", _facts(version=int(value), required=need))
    return CheckResult("CDK_BOOTSTRAP", "PASS", "BOOTSTRAP_CURRENT", _facts(version=int(value), required=need))


def _model_check(context: Context, reads: Mapping[str, ReadResult]) -> CheckResult:
    operation = _model_read(context)
    if operation is None:
        problem = context.model_problem or ("MODEL_ROUTE_UNCHECKED" if context.default_model else "CATALOG_UNREADABLE")
        return CheckResult("DEFAULT_MODEL", "FAIL" if problem == "MODEL_NOT_LISTED" else "UNKNOWN", problem, _facts())
    result = reads["default-model"]
    if result.state != "OK":
        if result.reason_code == "NOT_FOUND":
            return CheckResult("DEFAULT_MODEL", "FAIL", "MODEL_NOT_OFFERED", _facts())
        return CheckResult("DEFAULT_MODEL", "UNKNOWN", result.reason_code, _facts())
    doc = result.document if result.document is not None else MappingProxyType({})
    if operation[0] == "get-inference-profile":
        found, status = doc.get("inferenceProfileId"), doc.get("status")
    else:
        details = doc.get("modelDetails")
        details = details if isinstance(details, Mapping) else MappingProxyType({})
        lifecycle = details.get("modelLifecycle")
        found = details.get("modelId")
        status = lifecycle.get("status") if isinstance(lifecycle, Mapping) else None
    if found != context.default_model or not isinstance(status, str):
        return CheckResult("DEFAULT_MODEL", "UNKNOWN", "MALFORMED_RESPONSE", _facts())
    if status != "ACTIVE":
        return CheckResult("DEFAULT_MODEL", "FAIL", "MODEL_NOT_ACTIVE", _facts())
    # Offered in the Region is no proof that the account may call the model (model access, a service control policy, quotas): the reason says offered only.
    return CheckResult("DEFAULT_MODEL", "PASS", "MODEL_OFFERED", _facts())


def _docker_check(_context: Context, reads: Mapping[str, ReadResult]) -> CheckResult:
    result = reads["docker-info"]
    if result.state == "OK":
        return CheckResult("DOCKER", "PASS", "DOCKER_ANSWERS", _facts())
    if result.reason_code == "PROGRAM_MISSING":
        return CheckResult("DOCKER", "FAIL", "DOCKER_MISSING", _facts())
    if result.reason_code == "NONZERO_EXIT":
        return CheckResult("DOCKER", "FAIL", "DOCKER_NOT_ANSWERING", _facts())
    return CheckResult("DOCKER", "UNKNOWN", result.reason_code, _facts())


def _no_arguments(_context: Context) -> tuple[str, ...]:
    return ()


def _zone_arguments(context: Context) -> tuple[str, ...]:
    return ("--zone-names", *(name for name, _ in context.expected_azs))


COMMON_READS = (
    ReadSpec("caller-identity", "sts", "get-caller-identity", _no_arguments),
    ReadSpec("direct-azs", "ec2", "describe-availability-zones", _zone_arguments),
    ReadSpec("vpcs", "ec2", "describe-vpcs", _no_arguments),
)
COMMON_CHECKS = (
    CheckSpec("CALLER_ACCOUNT", ("caller-identity",), _account_check, halt_on_nonpass=True),
    CheckSpec("AZ_MAPPING", ("direct-azs",), _az_check),
    CheckSpec("VPC_OVERLAP", ("vpcs",), _vpc_check),
)


def _admin_arguments(_context: Context) -> tuple[str, ...]:
    return ("--role-name", ADMIN_ROLE)


def _bootstrap_arguments(_context: Context) -> tuple[str, ...]:
    return ("--name", BOOTSTRAP_PARAM)


def _model_arguments(context: Context) -> tuple[str, ...]:
    operation = _model_read(context)
    return operation[1] if operation else ()


def readiness_reads(context: Context) -> tuple[ReadSpec, ...]:
    """Issue 551: the AWS reads of the readiness checks, in order: the role Admin (only when the entry names no operator), the bootstrap version, and the
    Bedrock read of the default model (only when it has one: an inference-profile id or a foundation-model id)."""
    reads: list[ReadSpec] = []
    if context.operator is None:
        reads.append(ReadSpec("admin-role", "iam", "get-role", _admin_arguments))
    reads.append(ReadSpec("cdk-bootstrap", "ssm", "get-parameter", _bootstrap_arguments))
    operation = _model_read(context)
    if operation is not None:
        reads.append(ReadSpec("default-model", "bedrock", operation[0], _model_arguments))
    return tuple(reads)


# Issue 551: the commands of the machine itself, a closed list of its own: `docker info` only (the deploy builds and runs the CDK in a container, scripts/node.sh).
LOCAL_COMMANDS = (LocalSpec("docker-info", "docker", ("info",)),)
SAFE_LOCAL = frozenset({("docker", ("info",))})

# Issue 551: the readiness checks after the common ones, independent of the engine. Each declares the reads it may use; readiness_checks drops a read the
# context does not make (the role read of an entry with an operator, the model read of a model without one), and the evaluator then makes no use of it.
# Issue 1424: DEPLOY_REGION comes first and declares no read; it does not halt, so the later checks still run and report.
READINESS_CHECKS = (
    CheckSpec("DEPLOY_REGION", (), _region_check),
    CheckSpec("ADMIN_ROLE", ("admin-role",), _admin_check),
    CheckSpec("CDK_BOOTSTRAP", ("cdk-bootstrap",), _bootstrap_check),
    CheckSpec("DEFAULT_MODEL", ("default-model",), _model_check),
    CheckSpec("DOCKER", ("docker-info",), _docker_check),
)


def readiness_checks(context: Context) -> tuple[CheckSpec, ...]:
    made = {spec.read_id for spec in readiness_reads(context)} | {spec.read_id for spec in LOCAL_COMMANDS}
    return tuple(dataclasses.replace(spec, read_ids=tuple(r for r in spec.read_ids if r in made)) for spec in READINESS_CHECKS)


def _safe_arguments(context: Context, service: str, operation: str, arguments: tuple[str, ...]) -> bool:
    pair = (service, operation)
    if pair == ("sts", "get-caller-identity"):
        return arguments == ()
    if pair == ("ec2", "describe-availability-zones"):
        return arguments == ("--zone-names", *(name for name, _ in context.expected_azs))
    if pair == ("ec2", "describe-vpcs"):
        return arguments == ()
    if pair == ("iam", "get-role"):
        # The role the stage trusts when the entry names no operator; with an operator the stage does not trust it, so there is nothing to read.
        return context.operator is None and arguments == ("--role-name", ADMIN_ROLE)
    if pair == ("ssm", "get-parameter"):
        return arguments == ("--name", BOOTSTRAP_PARAM)
    if pair in (("bedrock", "get-inference-profile"), ("bedrock", "get-foundation-model")):
        return _model_read(context) == (operation, arguments)
    return False


SAFE_READS = frozenset({
    ("sts", "get-caller-identity"),
    ("ec2", "describe-availability-zones"),
    ("ec2", "describe-vpcs"),
    ("iam", "get-role"),
    ("ssm", "get-parameter"),
    ("bedrock", "get-inference-profile"),
    ("bedrock", "get-foundation-model"),
})


def _validate_bound(context: Context, bound: BoundRead) -> None:
    pair = (bound.spec.service, bound.spec.operation)
    if pair not in SAFE_READS or not _safe_arguments(context, *pair, bound.service_arguments):
        raise ValueError("AWS read is not authorized")


def _validate_local(spec: LocalSpec) -> None:
    if not isinstance(spec, LocalSpec) or not isinstance(spec.arguments, tuple) or (spec.program, spec.arguments) not in SAFE_LOCAL:
        raise ValueError("local command is not authorized")


def register(
    context: Context,
    reads: Sequence[ReadSpec],
    common: Sequence[CheckSpec],
    engine: Sequence[CheckSpec] = (),
    local: Sequence[LocalSpec] = (),
) -> Registration:
    read_ids = [spec.read_id for spec in reads] + [spec.read_id for spec in local]
    if any(not isinstance(read_id, str) or not read_id for read_id in read_ids) or len(read_ids) != len(set(read_ids)):
        raise ValueError("read IDs must be unique and non-empty")
    for spec in local:
        _validate_local(spec)
    bound: list[BoundRead] = []
    for spec in reads:
        arguments = spec.arguments(context)
        if not isinstance(arguments, tuple) or not all(isinstance(argument, str) for argument in arguments):
            raise ValueError("read arguments must be a tuple of strings")
        item = BoundRead(spec, arguments)
        _validate_bound(context, item)
        bound.append(item)
    checks = tuple(common) + tuple(engine)
    check_ids = [spec.check_id for spec in checks]
    if any(not isinstance(check_id, str) or not check_id for check_id in check_ids) or len(check_ids) != len(set(check_ids)):
        raise ValueError("check IDs must be unique and non-empty")
    available = set(read_ids)
    for spec in checks:
        if not isinstance(spec.read_ids, tuple) or len(spec.read_ids) != len(set(spec.read_ids)):
            raise ValueError("check dependencies must be a unique tuple")
        if any(read_id not in available for read_id in spec.read_ids):
            raise ValueError("check dependency is not registered")
    return Registration(tuple(bound), checks, len(common), tuple(local))


def _authorized_argv(context: Context, bound: BoundRead, aws_bin: str) -> list[str]:
    _validate_bound(context, bound)
    return [aws_bin, bound.spec.service, bound.spec.operation, *bound.service_arguments,
            "--region", context.region, "--output", "json"]


class AwsReader:
    def __init__(
        self,
        context: Context,
        registration: Registration,
        *,
        aws_bin: str,
        parent_environment: Mapping[str, str],
    ) -> None:
        self.context = context
        self.registration = registration
        self.aws_bin = aws_bin
        self.parent_environment = MappingProxyType(dict(parent_environment))

    def read(self, read_id: str) -> ReadResult:
        try:
            bound = next(item for item in self.registration.reads if item.spec.read_id == read_id)
        except StopIteration:
            raise KeyError(read_id) from None
        argv = _authorized_argv(self.context, bound, self.aws_bin)
        environment = dict(self.parent_environment)
        environment["AWS_PROFILE"] = self.context.profile
        environment["AWS_PAGER"] = ""
        environment["AWS_CLI_AUTO_PROMPT"] = "off"
        environment["AWS_IGNORE_CONFIGURED_ENDPOINT_URLS"] = "true"
        for key in tuple(environment):
            if key in ("AWS_REGION", "AWS_DEFAULT_REGION", "AWS_ENDPOINT_URL") or key.startswith("AWS_ENDPOINT_URL_"):
                environment.pop(key)
        try:
            process = subprocess.run(  # nosemgrep: dangerous-subprocess-use-audit -- the argv is one of the AWS reads of the closed read policy, rechecked just before; no shell
                argv, capture_output=True, text=True, encoding="utf-8", errors="strict",
                env=environment, timeout=READ_TIMEOUT_S,
            )  # nosec B603: closed AWS read policy rechecked immediately before launch
        except FileNotFoundError:
            return ReadResult(read_id, "UNKNOWN", "CLI_MISSING", None)
        except subprocess.TimeoutExpired:
            return ReadResult(read_id, "UNKNOWN", "TIMEOUT", None)
        except UnicodeDecodeError:
            return ReadResult(read_id, "UNKNOWN", "MALFORMED_RESPONSE", None)
        except Exception:
            return ReadResult(read_id, "UNKNOWN", "INTERNAL_ERROR", None)
        if process.returncode != 0:
            # Issue 551: the error code of the AWS CLI's own line, `An error occurred (<code>) when calling ...`; the rest of standard error is never kept.
            code = re.search(r"An error occurred \(([A-Za-z]{1,64})\)", process.stderr or "")
            if code and (code.group(1) in NOT_FOUND_CODES or code.group(1) in NOT_FOUND_CODES_OF.get(bound.spec.service, ())):
                return ReadResult(read_id, "UNKNOWN", "NOT_FOUND", None)
            denied = re.search(r"\b(?:AccessDenied|AccessDeniedException|UnauthorizedOperation)\b", process.stderr or "")
            return ReadResult(read_id, "UNKNOWN", "ACCESS_DENIED" if denied else "AWS_ERROR", None)
        if not process.stdout.strip():
            return ReadResult(read_id, "UNKNOWN", "MALFORMED_RESPONSE", None)
        try:
            parsed = json.loads(
                process.stdout,
                parse_constant=_reject_json_constant,
                parse_float=_finite_json_float,
            )
            frozen = _freeze(parsed)
        except (ValueError, TypeError):
            return ReadResult(read_id, "UNKNOWN", "MALFORMED_RESPONSE", None)
        if not isinstance(frozen, Mapping):
            return ReadResult(read_id, "UNKNOWN", "MALFORMED_RESPONSE", None)
        return ReadResult(read_id, "OK", "READ_OK", frozen)


# Issue 551: the AWS error codes that say the thing read does not exist (IAM, SSM and Bedrock), mapped to NOT_FOUND.
NOT_FOUND_CODES = frozenset({"NoSuchEntity", "ParameterNotFound", "ResourceNotFoundException"})
# The codes that say not found for one service only: Bedrock may answer GetFoundationModel or GetInferenceProfile for an id the Region does not have with
# ValidationException ("the provided model identifier is invalid") instead of ResourceNotFoundException; the preflight sends only ids of selectable catalog
# rows of the form _model_read builds, so that answer is a model the Region does not offer. The same code from IAM, SSM or STS stays AWS_ERROR.
NOT_FOUND_CODES_OF = MappingProxyType({"bedrock": frozenset({"ValidationException"})})


class LocalReader:
    """Issue 551: the one boundary for commands of the machine itself. It runs a registered LocalSpec, rechecked against SAFE_LOCAL right before the call,
    as an argument list with no shell, no input and a timeout; standard output and standard error are discarded. Results: READ_OK, PROGRAM_MISSING (the
    program cannot be started), NONZERO_EXIT, TIMEOUT or INTERNAL_ERROR."""

    def __init__(self, registration: Registration, *, docker_bin: str, parent_environment: Mapping[str, str]) -> None:
        self.registration = registration
        self.programs = MappingProxyType({"docker": docker_bin})
        self.parent_environment = MappingProxyType(dict(parent_environment))

    def read(self, read_id: str) -> ReadResult:
        try:
            spec = next(item for item in self.registration.local if item.read_id == read_id)
        except StopIteration:
            raise KeyError(read_id) from None
        _validate_local(spec)
        argv = [self.programs[spec.program], *spec.arguments]
        try:
            process = subprocess.run(  # nosemgrep: dangerous-subprocess-use-audit -- the argv is `docker info` of the closed local list, rechecked just before; no shell
                argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                env=dict(self.parent_environment), timeout=READ_TIMEOUT_S,
            )  # nosec B603: closed local command list rechecked immediately before launch
        except (FileNotFoundError, PermissionError, NotADirectoryError):
            return ReadResult(read_id, "UNKNOWN", "PROGRAM_MISSING", None)
        except subprocess.TimeoutExpired:
            return ReadResult(read_id, "UNKNOWN", "TIMEOUT", None)
        except Exception:
            return ReadResult(read_id, "UNKNOWN", "INTERNAL_ERROR", None)
        if process.returncode != 0:
            return ReadResult(read_id, "UNKNOWN", "NONZERO_EXIT", None)
        return ReadResult(read_id, "OK", "READ_OK", MappingProxyType({}))


class Readers:
    """The reader `run_checks` gets from `main`: a read of the closed local list goes to the LocalReader, every other read to the AwsReader."""

    def __init__(self, aws: AwsReader, local: LocalReader) -> None:
        self.aws, self.local = aws, local

    def read(self, read_id: str) -> ReadResult:
        if any(spec.read_id == read_id for spec in self.local.registration.local):
            return self.local.read(read_id)
        return self.aws.read(read_id)


def run_checks(
    context: Context,
    registration: Registration,
    reader: AwsReader,
) -> tuple[CheckResult, ...]:
    cache: dict[str, ReadResult] = {}
    results: list[CheckResult] = []
    for check in registration.checks:
        for read_id in check.read_ids:
            if read_id not in cache:
                cache[read_id] = reader.read(read_id)
        declared = MappingProxyType({read_id: cache[read_id] for read_id in check.read_ids})
        result = check.evaluate(context, declared)
        if result.check_id != check.check_id:
            raise ValueError("evaluator returned the wrong check ID")
        results.append(result)
        if check.halt_on_nonpass and result.state != "PASS":
            break
    return tuple(results)


def _masked_account(value: object) -> str:
    return "********" + value[-4:] if isinstance(value, str) and re.fullmatch(r"[0-9]{12}", value) else "<unavailable>"


# Issue 551: what to do about a check that did not pass, one line on standard error per such check (its reason code first). The lines hold no value read from
# AWS or from Docker.
ACTIONS = MappingProxyType({
    "REGION_NOT_DEPLOYABLE": "the CDK app deploys a stage only in " + " and ".join(DEPLOYABLE_REGIONS) + " and refuses any other Region at synth: set "
                             "\"region\" of the account entry to one of them (or choose one with setup.sh --region), then run the preflight again.",
    "ADMIN_ROLE_MISSING": "the account has no IAM role Admin, which the stage trusts when the account entry names no operator: name an operator in the "
                          "account entry (\"operator\": {\"kind\": \"role\", \"name\": \"<role>\"}) or create the role Admin, then run the preflight again.",
    "BOOTSTRAP_OUTDATED": "the CDK bootstrap of the account and Region is older than the deploy needs (scripts/lib/bootstrap-min-version.txt), and the deploy "
                          "never changes an existing bootstrap: upgrade it with cdk bootstrap, then run the preflight again.",
    "MODEL_NOT_OFFERED": "Bedrock in the stage's Region does not offer the stage's default model: name another defaultModel (opencodeDefaultModel for "
                         "a stage whose defaultEngine is opencode) in the account entry, or deploy in a Region that offers it.",
    "MODEL_NOT_ACTIVE": "the stage's default model is not active in the stage's Region: name another defaultModel (opencodeDefaultModel for a stage "
                        "whose defaultEngine is opencode) in the account entry.",
    "MODEL_NOT_LISTED": "the account entry's defaultModel (opencodeDefaultModel for a stage whose defaultEngine is opencode) is not a selectable model "
                        "of its engine in engine/catalog/models.json: name one of its ids with a smoke record.",
    "MODEL_ROUTE_UNCHECKED": "the stage's default model runs on a route that the Bedrock control plane does not describe, so the preflight cannot check it.",
    "CATALOG_UNREADABLE": "engine/catalog/models.json cannot be read or names no single default model.",
    "DOCKER_MISSING": "the deploy runs the CDK in a container and no Docker program can be started: install Docker, then run the preflight again.",
    "DOCKER_NOT_ANSWERING": "the Docker daemon does not answer docker info: start Docker Desktop (macOS) or the docker service (Linux), then run the "
                            "preflight again.",
})


def _print_results(context: Context, results: Sequence[CheckResult], *, expected_count: int) -> int:
    for result in results:
        suffix = ""
        if result.check_id == "CALLER_ACCOUNT":
            suffix = " account=" + _masked_account(result.facts.get("account"))
        print(f"DEPLOY-PREFLIGHT {result.state} {result.check_id} {result.reason_code}{suffix}")
        if result.state != "PASS" and result.reason_code in ACTIONS:
            print(f"deploy-preflight: {result.reason_code}: {ACTIONS[result.reason_code]}", file=sys.stderr)
    if len(results) == expected_count and all(result.state == "PASS" for result in results):
        print(f"DEPLOY-PREFLIGHT READY stage={context.stage} region={context.region} "
              f"account={_masked_account(context.expected_account)}")
        return 0
    print(f"DEPLOY-PREFLIGHT NOT-READY stage={context.stage}")
    return 1


# Issue 1425: the value of `--profile`, the AWS CLI profile of every AWS read: 1 to 128 letters, digits or . _ - + = @, never starting with `-`.
_READ_PROFILE_FORM = re.compile(r"[A-Za-z0-9._+=@][A-Za-z0-9._+=@-]{0,127}")
# Issue 1425: the one line on standard error after `USAGE target-config`. It is fixed text: it names no path, no profile and no reason of the TargetError.
TARGET_CONFIG_HINT = ("deploy-preflight: HAMH_AWS_PROFILE names an account entry by its profile; to read with another AWS CLI profile "
                      "(a file setup's runner generated names hamh-setup), leave it unset and pass --profile <your profile>")


def parse_arguments(argv: Sequence[str]) -> tuple[str, str | None] | None:
    """(stage, read profile or None) of `--stage <name> [--profile <AWS CLI profile>]`, the two in either order and each at most once; None for any other
    argument list. Issue 1168: any stage name aws_target.stage_name takes. Issue 1425: `--profile` names only the profile of the AWS reads."""
    if len(argv) % 2:
        return None
    options: dict[str, str] = {}
    for name, value in zip(argv[0::2], argv[1::2]):
        if name not in ("--stage", "--profile") or name in options:
            return None
        options[name] = value
    if "--stage" not in options:
        return None
    profile = options.get("--profile")
    if profile is not None and not _READ_PROFILE_FORM.fullmatch(profile):
        return None
    try:
        return aws_target.stage_name(options["--stage"], {}), profile
    except aws_target.TargetError:
        return None


def main(argv: Sequence[str], *, environ: Mapping[str, str] | None = None, aws_bin: str | None = None) -> int:
    environment = os.environ if environ is None else environ
    parsed = parse_arguments(argv)
    if parsed is None:
        print("DEPLOY-PREFLIGHT USAGE arguments")
        return 2
    stage, read_profile = parsed
    try:
        target = aws_target.select(environment)
        azs, az_ids = aws_target.stage_azs(target, stage)
        expected = tuple(zip(azs, az_ids))
        # Issue 551: the stage's default model, that of its default engine: the entry's defaultModel or the catalog's default, or for an entry whose
        # defaultEngine is opencode its opencodeDefaultModel or OpenCode's catalog default.
        model, problem = _stage_default_model(_entry_of(environment, target))
        # Issue 1425: `--profile` replaces the entry's profile for the reads alone; the entry, its account and its operator stay those of the selection.
        context = Context(
            stage=stage, region=target.region, profile=read_profile or target.profile, expected_account=target.account,
            expected_azs=expected, wanted_cidr=VPC_CIDR,
            owned_tags=(("project", PROJECT), ("stage", stage)), operator=target.operator, vpc_setting=vpc_setting(environment),
            default_model=model, model_problem=problem,
        )
        # The common checks, then the readiness checks, then no
        # engine checks yet.
        registration = register(context, (*COMMON_READS, *readiness_reads(context)), (*COMMON_CHECKS, *readiness_checks(context)),
                                engine=(), local=LOCAL_COMMANDS)
        aws = AwsReader(context, registration, aws_bin=aws_bin or environment.get("DEPLOY_AWS_BIN", "aws"),
                        parent_environment=environment)
        # DEPLOY_DOCKER_BIN is the test hook of the Docker program, as DEPLOY_AWS_BIN is the AWS CLI's.
        local = LocalReader(registration, docker_bin=environment.get("DEPLOY_DOCKER_BIN") or "docker", parent_environment=environment)
        results = run_checks(context, registration, Readers(aws, local))
        return _print_results(context, results, expected_count=len(registration.checks))
    except aws_target.TargetError:
        print("DEPLOY-PREFLIGHT USAGE target-config")
        print(TARGET_CONFIG_HINT, file=sys.stderr)
        return 2
    except Exception:
        result = CheckResult("PREFLIGHT", "UNKNOWN", "INTERNAL_ERROR", _facts())
        context = Context("direct", "<unavailable>", "", "", (), VPC_CIDR, ())
        return _print_results(context, (result,), expected_count=1)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
