"""What a new worker runtime version does to the pin of a running run, in words (issue 1247).

A run's first session pins an endpoint of the worker runtime on the run's Run item: `runtimeEndpoint` and `runtimeVersion` (run-session `pin_runtime`), and
every later call on the run's sessions names that endpoint. The deploy guard of scripts/lib/deploy.py refuses a new worker runtime version while a run is
running; with its report on, it reads each running run's pin first and prints one `deploy: run <id> ...` line per run, which this module words:

- `v<N>` (`v` and a number without a leading zero, the rule of deploy.py `VERSION_ENDPOINT`): the run stays on version N, and the deploy keeps that
  endpoint while the run runs (deploy.py `version_endpoints` keeps every endpoint a RUNNING run is pinned to);
- `live`: the run takes the new version at its next session, because `live` moves to it;
- `DEFAULT`: the run takes the newest version of its runtime at its next session (a microVM run with `DEFAULT` is pinned again to what `live` serves then);
- no pin: the run has no session yet, and its first session takes the version `live` serves then;
- any other name: an endpoint the deploy does not keep;
- a read that failed: the pin is unknown, with the reason in a few words; a denied read names the denied action and its resource (issue 1380).

The lines are a report, never a refusal: no line starts with a marker of the deploy's own result lines. Standard library only; no AWS call and no process.
Tests: scripts/tests/test_i1247_runtime_pins.py, and the guard's lines in scripts/tests/test_deploy.py (`test_i1247_`).
"""

from __future__ import annotations

import re

# The endpoint a run pins on worker version N (the same rule as deploy.py VERSION_ENDPOINT).
VERSION_ENDPOINT = re.compile(r"v([1-9][0-9]*)")
# The guard reads the pins of the first SHOWN running runs, as many as its refusal names.
SHOWN = 20
# The longest reason of a failed read that a line carries.
REASON_CHARS = 120
# Issue 1380: the longest reason of a denied read in its short form (the call, the operation, the error and the denied action with its resource, as `denied_words`
# writes it). The tests hold a key in us-east-1 and one in us-gov-west-1 (partition aws-us-gov) under it. With the 8-character run id of the tests and a key in
# us-east-1 the whole line is 200 characters; a 26-character run id adds 18, a longer partition or Region name adds its length.
DENIED_CHARS = 160
# The words that start the deploy's result lines; a reason never carries them.
MARKERS = re.compile(r"DEPLOY-[A-Z]+")
# The parts of an AWS CLI error that a denied read keeps: the call that deploy.py names first, the error and the operation, and the denied action with its resource.
CALL_HEAD = re.compile(r"([a-z0-9-]+ [a-z0-9-]+): ")
ERROR_OPERATION = re.compile(r"An error occurred \(([A-Za-z0-9]+)\) when calling the ([A-Za-z0-9]+) operation")
DENIED_PERMISSION = re.compile(r"not authorized to perform: ([A-Za-z0-9-]+:[A-Za-z0-9*]+) on resource: (\S+)")


def pin_line(run: str, endpoint: str | None, version: str | None, protocol: str | None = None) -> str:
    """The sentence after `deploy: ` for a run whose Run item names `endpoint` (runtimeEndpoint) and `version` (runtimeVersion); either may be None.
    Issue 1247 part B: `protocol`, the image protocol the Run item records (imageProtocol), joins the version of a `v<N>` pin when it is given."""
    if not endpoint:
        return f"run {run} has no pin: it has no session yet, and its first session takes the version live serves then"
    m = VERSION_ENDPOINT.fullmatch(endpoint)
    if m:
        n = m.group(1)
        worker = f", worker protocol {protocol}" if protocol else ""
        return f"run {run} is pinned to {endpoint} (version {n}{worker}): it stays on version {n}, and the deploy keeps {endpoint} while the run runs"
    if endpoint == "live":
        first = f" (version {version} at its first session)" if version else ""
        return f"run {run} is pinned to live{first}: it takes the new version at its next session"
    if endpoint == "DEFAULT":
        return f"run {run} is pinned to DEFAULT: it takes the newest version of its runtime at its next session"
    return f"run {run} is pinned to {endpoint}, an endpoint the deploy does not keep: its sessions call that endpoint while it exists"


def denied_words(words: str) -> str | None:
    """Issue 1380: the short form of a denied read, `<call>: <Operation> <Error>: <action> on <resource>`, when `words` (one line without a marker word) holds
    the AWS CLI's error and operation and the action that was denied with its resource. The CLI's own words ("aws: [ERROR]: An error occurred") and the
    rest of the service's message go. None for a reason of any other shape, and for a short form longer than DENIED_CHARS."""
    error, denied = ERROR_OPERATION.search(words), DENIED_PERMISSION.search(words)
    if not (error and denied):
        return None
    head = CALL_HEAD.match(words)
    # A service may quote the resource or end the sentence right after it: the quotes and the closing mark are not part of the ARN.
    resource = denied.group(2).strip("\"'").rstrip(".,;)")
    short = f"{head.group(1) + ': ' if head else ''}{error.group(2)} {error.group(1)}: {denied.group(1)} on {resource}"
    return short if len(short) <= DENIED_CHARS else None


def unread_line(run: str, reason: str) -> str:
    """The sentence after `deploy: ` for a run whose Run item could not be read: the pin is unknown, the reason on one line, short, without a marker word.
    A denied read names the denied action and its resource in full (`denied_words`); any other reason is cut at REASON_CHARS."""
    words = " ".join(MARKERS.sub("", reason or "").split())
    short = denied_words(words)
    if short:
        words = short
    elif len(words) > REASON_CHARS:
        words = words[:REASON_CHARS - 3].rstrip() + "..."
    return f"run {run}: pin unknown (its Run item could not be read: {words or 'no answer'})"


def more_line(rest: int) -> str:
    """The sentence after `deploy: ` for the running runs past the first SHOWN."""
    return f"{rest} more running run(s): their pins are not read (the guard reads the first {SHOWN})"


def pin_of(doc: object) -> tuple[str | None, str | None]:
    """runtimeEndpoint and runtimeVersion of a `dynamodb get-item` answer (None for a member it lacks). An answer of another shape raises ValueError."""
    if doc is None:
        return None, None
    if not isinstance(doc, dict):
        raise ValueError("the answer is no object")
    item = doc.get("Item", {})
    if not isinstance(item, dict):
        raise ValueError("Item is no object")
    out = []
    for name in ("runtimeEndpoint", "runtimeVersion"):
        member = item.get(name)
        if member is None:
            out.append(None)
            continue
        value = member.get("S") if isinstance(member, dict) else None
        if not isinstance(value, str):
            raise ValueError(f"{name} is no string")
        out.append(value)
    return out[0], out[1]
