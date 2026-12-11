#!/usr/bin/env python3
"""Tag every project resource of a test account with auto-delete=no, so that an account clean-up service keeps it.

An account clean-up service deletes untagged resources about a week after it first sees them; the tag auto-delete=no exempts a resource. This tool is idempotent:
run it after every deploy or E2E run that creates resources in such an account. scripts/deploy.sh runs `apply --stage <stage>` and then `verify --stage <stage>`
as its last step that changes a stage of an entry with role test.

  keep_tag.py plan   [--stage <name>]   list what would be tagged (no change)
  keep_tag.py apply  [--stage <name>]   tag it (Resource Groups Tagging API, 20 ARNs per call; one Auto Scaling call per managed-instance group; one IAM call per
                                        customer managed policy)
  keep_tag.py verify [--stage <name>]   exit 1 when a project resource still lacks auto-delete=no, or when it finds no project resource at all

Scope: the resources of the selected Region that carry the tag project=<value>, for the value of either generation of names,
the AgentCore runtime log groups under the name prefixes of both generations (AgentCore makes one untagged log
group for every endpoint version of a runtime, so the project tag filter cannot see them), and the AgentCore managed-instance groups, the Auto Scaling groups named
agentcore-managed-instances-<first word>_ that AgentCore makes for a capacity provider (its propagated tags reach the machines, volumes and network interfaces, never the
group). `--stage <name>` limits every read to that stage of both generations: the tag filter adds stage=<name>, and the prefixes become <first word>_<name>_. Nothing else is
touched. The customer managed policies named <first word>-<stage>- (the delivery stack's hamh-<stage>-repo-gateway-follow-up, which CloudFormation cannot
tag and the tagging API does not list) are read with IAM's list-policies and tagged with tag-policy; their counts are a line of their own (`global <profile>:...`,
and `policies-tagged=<n> policies-failed=<n>` before the summary of `apply`, which stays its last line), and a policy whose tag fails fails the apply.
A group gets the keep tag alone, with PropagateAtLaunch=true, never project or stage: teardown counts what carries those two, and the group leaves with its capacity
provider. A group counts as kept when its auto-delete tag is no or never and propagates at launch. CloudFormation stacks and DynamoDB stream ARNs are
skipped: the tagging API cannot tag them and the clean-up service does not delete them. A KMS key in PendingDeletion (or one describe-key no longer finds) is skipped too:
KMS refuses every tag on it. An ARN whose tag fails with a *NotFound code, or a KMS key whose tag fails as pending deletion, counts as skipped, not failed: the tag index keeps an
entry for a deleted resource for a while. A group whose tag call fails is read again by name: when the answer has no group it is gone and counts as skipped, any other answer
is a failure. `apply` prints `tagged=<n> skipped=<n> failed=<n> runtime-log-groups=<n> groups=<n> groups-skipped=<n> groups-failed=<n>` and a SKIPPED or FAILED line per
such ARN or group; it exits 1 only for a failure. A bad mode or a `--stage` without a stage name (lib/aws_target.py is_stage_name) exits 2 before any AWS call.

The account and the profile are those of the accounts file entry (lib/aws_target.py): HAMH_AWS_PROFILE names the entry, else the active one; an ambient AWS_PROFILE
never applies. The tool refuses unless the entry's role is `test` and STS answers with the entry's account. The Region is the entry's, or KEEP_REGION. KEEP_AWS_BIN names
the AWS CLI program (default aws).
"""

import json
import os
import subprocess  # nosec B404: starts the AWS CLI with an argument list, never through a shell
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "lib"))
import aws_target  # noqa: E402

# The generations of names whose resources are kept: (project tag value, first word of the runtime names). The second row is the frozen row of the previous names.
GENERATIONS = (
    ("current names", "hyperscale-agent-meta-harness", "hamh"),
    ("previous names", "cline-agentcore-harness", "cah"),  # COMPAT-CAH-STAGE
)
KEEP_KEY, KEEP_VALUE = "auto-delete", "no"
EXEMPT_VALUES = ("no", "never")
GONE = "gone"  # the key state this tool gives a KMS key that describe-key no longer finds
PENDING_KEY_STATES = ("PendingDeletion", GONE)
AWS_BIN = os.environ.get("KEEP_AWS_BIN", "aws")
MODES = ("plan", "apply", "verify")
USAGE = "usage: keep_tag.py plan|apply|verify [--stage <name>]"
GROUP_PREFIX = "agentcore-managed-instances-"  # the name AgentCore gives the Auto Scaling group of a capacity provider: this prefix and the provider id


def run_aws(profile, region, *args):
    """One AWS CLI call: the finished process."""
    env = dict(os.environ, AWS_PROFILE=profile, AWS_PAGER="")
    return subprocess.run([AWS_BIN, *args, "--region", region, "--output", "json"], capture_output=True, text=True, env=env)  # nosec B603: argument list, no shell  # nosemgrep: dangerous-subprocess-use-audit, dangerous-subprocess-use-tainted-env-args -- argument list built here from the accounts-file entry, no shell; the program is the AWS CLI that KEEP_AWS_BIN names


def aws(profile, region, *args, missing=(), soft=False):
    """Run one AWS CLI call. A failure whose code is in `missing` returns None; with `soft`, any other failure returns {} (an unknown answer) in place of exiting."""
    out = run_aws(profile, region, *args)
    if out.returncode != 0 and any(f"({code})" in out.stderr for code in missing):
        return None
    if out.returncode != 0 and soft:
        return {}
    if out.returncode != 0:
        sys.exit(f"aws {' '.join(args[:2])} failed: {out.stderr.strip()[:300]}")
    return json.loads(out.stdout or "{}")


def is_kms_key(arn):
    parts = arn.split(":", 5)
    return len(parts) > 5 and parts[2] == "kms" and parts[5].startswith("key/")


def skipped(arn, key_state=None, error=None):
    """True for what the tool leaves alone: what the tagging API cannot tag and the clean-up service does not delete (CloudFormation stacks, DynamoDB streams), a KMS key
    that waits for deletion (it refuses every tag), and an ARN whose tag failed with a *NotFound code, or a KMS key whose tag failed because it is pending deletion (the
    tag index keeps an entry for a deleted resource for a while)."""
    parts = arn.split(":", 5)
    service, rest = parts[2], parts[5] if len(parts) > 5 else ""
    if service == "cloudformation" or (service == "dynamodb" and "/stream/" in rest):
        return True
    if key_state in PENDING_KEY_STATES:
        return True
    if error:
        code, message = error.get("ErrorCode") or "", error.get("ErrorMessage") or ""
        return code.endswith(("NotFound", "NotFoundException")) or (is_kms_key(arn) and "pending deletion" in f"{code} {message}".lower())
    return False


def key_state(profile, region, arn):
    """The KeyState of a KMS key ARN; None for any other ARN or when describe-key gives no answer (the key is then tagged as usual), and GONE for a key that describe-key
    no longer finds (a stale tag-index entry)."""
    if not is_kms_key(arn):
        return None
    data = aws(profile, region, "kms", "describe-key", "--key-id", arn, missing=("NotFoundException",), soft=True)
    return GONE if data is None else data.get("KeyMetadata", {}).get("KeyState")


def project_resources(profile, region, project, stage=None):
    filters = ["Key=project,Values=" + project] + (["Key=stage,Values=" + stage] if stage else [])
    data = aws(profile, region, "resourcegroupstaggingapi", "get-resources", "--tag-filters", *filters)
    return [(item["ResourceARN"], {t["Key"]: t["Value"] for t in item["Tags"]}) for item in data.get("ResourceTagMappingList", [])]


def name_word(word, stage=None):
    """The start of the AgentCore names of a generation: `<first word>_`, or `<first word>_<stage>_` for one stage."""
    return word + "_" + (stage + "_" if stage else "")


def runtime_log_groups(profile, region, word, stage=None):
    data = aws(profile, region, "logs", "describe-log-groups", "--log-group-name-prefix", "/aws/bedrock-agentcore/runtimes/" + name_word(word, stage))
    out = []
    for group in data.get("logGroups", []):
        arn = group["arn"]
        if arn.endswith(":*"):  # the CLI shows a log group ARN with the wildcard of a log stream; str.removesuffix needs Python 3.9 and this script starts with the system python3 of a build host, which can be 3.7
            arn = arn[:-2]
        tags = aws(profile, region, "logs", "list-tags-for-resource", "--resource-arn", arn).get("tags", {})
        out.append((arn, tags))
    return out


def all_groups(profile, region):
    """Every Auto Scaling group of the Region, managed groups included (IncludeManagedResources defaults to true): (name, tags) with each tag a dict."""
    data = aws(profile, region, "autoscaling", "describe-auto-scaling-groups")
    return [(g["AutoScalingGroupName"], g.get("Tags", [])) for g in data.get("AutoScalingGroups", [])]


def managed_groups(groups, word, stage=None):
    """The AgentCore managed-instance groups of a generation (and of one stage), by name."""
    start = GROUP_PREFIX + name_word(word, stage)
    return [(name, tags) for name, tags in groups if name.startswith(start)]


def group_kept(tags):
    """A group is kept when its auto-delete tag exempts it and reaches the machines it launches."""
    return any(t.get("Key") == KEEP_KEY and t.get("Value") in EXEMPT_VALUES and t.get("PropagateAtLaunch") is True for t in tags)


def tag_group(profile, region, name):
    """Give one group the keep tag alone, propagated at launch: None when it took, else (`skipped` or `failed`, the reason)."""
    spec = "ResourceId={},ResourceType=auto-scaling-group,Key={},Value={},PropagateAtLaunch=true".format(name, KEEP_KEY, KEEP_VALUE)
    out = run_aws(profile, region, "autoscaling", "create-or-update-tags", "--tags", spec)
    if out.returncode == 0:
        return None
    why = (out.stderr.strip().splitlines() or [str(out.returncode)])[-1][:160]
    again = run_aws(profile, region, "autoscaling", "describe-auto-scaling-groups", "--auto-scaling-group-names", name)
    if again.returncode == 0 and not json.loads(again.stdout or "{}").get("AutoScalingGroups"):
        return "skipped", why + " (the group is gone)"
    return "failed", why


def managed_policies(profile, region, word, stage=None):
    """Issue 457: the customer managed policies of a generation (and of one stage), by name `<first word>-[<stage>-]`, with their
    tags. CloudFormation cannot tag a managed policy (the delivery stack's `hamh-<stage>-repo-gateway-follow-up`), so the tagging API's index has
    none, and only IAM's own `tag-policy` tags one."""
    start = word + "-" + (stage + "-" if stage else "")
    data = aws(profile, region, "iam", "list-policies", "--scope", "Local")
    out = []
    for p in data.get("Policies", []):
        if p["PolicyName"].startswith(start):
            listed = aws(profile, region, "iam", "list-policy-tags", "--policy-arn", p["Arn"], missing=("NoSuchEntity",))
            if listed is not None:
                out.append((p["Arn"], {t["Key"]: t["Value"] for t in listed.get("Tags", [])}))
    return out


def tag_policy(profile, region, arn):
    """Give one customer managed policy the keep tag: None when it took, else the reason."""
    out = run_aws(profile, region, "iam", "tag-policy", "--policy-arn", arn, "--tags", "Key={},Value={}".format(KEEP_KEY, KEEP_VALUE))
    if out.returncode == 0:
        return None
    return (out.stderr.strip().splitlines() or [str(out.returncode)])[-1][:160]


def parse_args(argv):
    """(mode, stage) from the arguments, or None for a usage error: a mode of MODES, then at most `--stage <name>` with a stage name."""
    mode = argv[0] if argv else "plan"
    rest = argv[1:]
    if mode not in MODES:
        return None
    if not rest:
        return mode, None
    if len(rest) != 2 or rest[0] != "--stage" or not aws_target.is_stage_name(rest[1]):
        return None
    return mode, rest[1]


def main():
    parsed = parse_args(sys.argv[1:])
    if parsed is None:
        print(USAGE, file=sys.stderr)
        return 2
    mode, stage = parsed
    try:
        target = aws_target.select()
    except aws_target.TargetError as exc:
        print(f"keep_tag: {exc}", file=sys.stderr)
        return 2
    if target.role != "test":
        print(f"keep_tag: refusing: accounts-file entry {target.profile} has role {target.role}; only role test is supported. HAMH_AWS_PROFILE names the entry to use.",
              file=sys.stderr)
        return 1
    profile, region = target.profile, os.environ.get("KEEP_REGION", target.region)
    who = aws(profile, region, "sts", "get-caller-identity")["Account"]
    if who != target.account:
        print(f"keep_tag: refusing: STS returns account {who} for profile {profile}, but the accounts-file entry names {target.account}.", file=sys.stderr)
        return 1
    todo, kept, skip, found, log_todo, per_gen, group_todo = [], [], [], 0, [], [], []
    groups = all_groups(profile, region)
    # IAM is global, so its policies are read once per generation, on a line of their own; the summary lines of before keep their bytes.
    policy_todo, policy_counts = [], []
    for label, project, word in GENERATIONS:
        mine = managed_policies(profile, region, word, stage)
        found += len(mine)
        here = [a for a, tags in mine if tags.get(KEEP_KEY) not in EXEMPT_VALUES]
        policy_todo += here
        policy_counts.append(f"{label}: managed-policies={len(mine)} policies-to-tag={len(here)}")
    for label, project, word in GENERATIONS:
        rows = project_resources(profile, region, project, stage)
        logs = runtime_log_groups(profile, region, word, stage)
        mine = managed_groups(groups, word, stage)
        found += len(rows) + len(logs) + len(mine)
        todo_here = []
        for arn, tags in rows:
            if skipped(arn):
                skip.append(arn)
            elif tags.get(KEEP_KEY) in EXEMPT_VALUES:
                kept.append(arn)
            elif skipped(arn, key_state=key_state(profile, region, arn)):
                skip.append(arn)
            else:
                todo_here.append(arn)
        log_here = [(arn, project) for arn, tags in logs if tags.get(KEEP_KEY) not in EXEMPT_VALUES]
        group_here = [name for name, tags in mine if not group_kept(tags)]
        todo += todo_here
        log_todo += log_here
        group_todo += group_here
        per_gen.append(f"{label}: project resources={len(rows)} runtime-log-groups={len(logs)} to-tag={len(todo_here)} log-groups-to-tag={len(log_here)} "
                       f"managed-instance-groups={len(mine)} groups-to-tag={len(group_here)}")
    print(f"{region} {profile}: " + "; ".join(per_gen) + f"; already-tagged={len(kept)} skipped={len(skip)}")
    print("global " + profile + ": " + "; ".join(policy_counts))
    if mode == "plan":
        for arn in todo + [a for a, _ in log_todo] + group_todo + policy_todo:
            print("  would tag", arn)
        return 0
    if mode == "verify":
        if not found:
            print("keep_tag: no project resource found under either generation of names; verification proves nothing when nothing is read.")
            return 1
        for arn in todo + [a for a, _ in log_todo] + group_todo + policy_todo:
            print("  MISSING", arn)
        return 1 if todo or log_todo or group_todo or policy_todo else 0
    # The policies are tagged first and their line printed before the summary, so the summary stays the tool's last line (the deploy
    # record keeps that line as `apply`, and the line of a run with no policy failure keeps its bytes).
    policy_failed = {}
    for arn in policy_todo:
        why = tag_policy(profile, region, arn)
        if why is not None:
            policy_failed[arn] = why
    print(f"policies-tagged={len(policy_todo) - len(policy_failed)} policies-failed={len(policy_failed)}")
    for arn, why in policy_failed.items():
        print("  FAILED", arn, why)
    failed, gone = {}, {}
    for i in range(0, len(todo), 20):
        chunk = todo[i:i + 20]
        res = aws(profile, region, "resourcegroupstaggingapi", "tag-resources", "--resource-arn-list", *chunk, "--tags", f"{KEEP_KEY}={KEEP_VALUE}")
        for arn, why in res.get("FailedResourcesMap", {}).items():
            (gone if skipped(arn, error=why) else failed)[arn] = why
    for arn, project in log_todo:  # also gets the project tag, so that teardown and this tool find the group next time
        aws(profile, region, "logs", "tag-resource", "--resource-arn", arn, "--tags", f"{KEEP_KEY}={KEEP_VALUE},project={project}")
    # Issue 494: the keep tag alone, never project or stage (teardown counts what carries those two; the group leaves with its capacity provider).
    group_out = {"skipped": {}, "failed": {}}
    for name in group_todo:
        res = tag_group(profile, region, name)
        if res is not None:
            group_out[res[0]][name] = res[1]
    group_tagged = len(group_todo) - len(group_out["skipped"]) - len(group_out["failed"])
    print(f"tagged={len(todo) - len(failed) - len(gone)} skipped={len(gone)} failed={len(failed)} runtime-log-groups={len(log_todo)} "
          f"groups={group_tagged} groups-skipped={len(group_out['skipped'])} groups-failed={len(group_out['failed'])}")
    for arn, why in gone.items():
        print("  SKIPPED", arn, why.get("ErrorCode"), why.get("ErrorMessage", "")[:160])
    for name, why in group_out["skipped"].items():
        print("  SKIPPED", name, why)
    for arn, why in failed.items():
        print("  FAILED", arn, why.get("ErrorCode"), why.get("ErrorMessage", "")[:160])
    for name, why in group_out["failed"].items():
        print("  FAILED", name, why)
    return 1 if failed or group_out["failed"] or policy_failed else 0


if __name__ == "__main__":
    sys.exit(main())
