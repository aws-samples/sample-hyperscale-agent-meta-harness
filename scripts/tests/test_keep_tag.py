# COMPAT-CAH-STAGE: this file tests scripts/keep_tag.py, which tags the resources of both generations of names (the project tag of the previous names too).
"""Tests for scripts/keep_tag.py: tag every project resource of a test account with auto-delete=no, so that an account clean-up service keeps it.

The tool takes the account and the profile from lib/aws_target.py (HAMH_AWS_PROFILE names the entry; an ambient AWS_PROFILE never applies), refuses unless STS
answers with that entry's account and the entry's role is `test`, and covers both generations of names: the resources that carry the current project tag or the
project tag of the previous names, and the AgentCore runtime log groups under both name prefixes (they carry no tag the tagging API can find). `verify` exits 1 while
one lacks the tag, and also when it finds no project resource in either generation (a tool that reads nothing proves nothing).

A stand-in `aws` (KEEP_AWS_BIN) keeps a small world in a JSON file and records every call.

Run: python3 -B -m unittest discover -s scripts/tests -p test_keep_tag.py
Standard library only.
"""

from __future__ import annotations

import ast
import importlib.util
import json
import os
import re
import subprocess  # nosec B404: tests start the script under test with argument lists, never a shell
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "scripts" / "keep_tag.py"
sys.path.insert(0, str(REPO / "scripts" / "tests"))
import accounts_fixture as fx  # noqa: E402

NEW_PROJECT = "hyperscale-agent-meta-harness"
OLD_PROJECT = "cline-agentcore-harness"  # COMPAT-CAH-STAGE

FAKE_AWS = r'''#!/usr/bin/env python3
import json, os, sys
state_path = os.environ["FAKE_STATE"]
args = sys.argv[1:]
S = json.load(open(state_path))
with open(state_path + ".calls", "a") as f:
    f.write(json.dumps({"args": args, "profile": os.environ.get("AWS_PROFILE"), "region": args[args.index("--region") + 1] if "--region" in args else None}) + "\n")
def save():
    json.dump(S, open(state_path, "w"))
def arg(n, d=None):
    return args[args.index(n) + 1] if n in args else d
def after(n):
    out = []
    for a in args[args.index(n) + 1:]:
        if a.startswith("--"):
            break
        out.append(a)
    return out
svc, op = args[0], args[1]
if (svc, op) == ("sts", "get-caller-identity"):
    print(json.dumps({"Account": os.environ.get("FAKE_ACCOUNT") or S["account"]})); sys.exit(0)
if (svc, op) == ("resourcegroupstaggingapi", "get-resources"):
    # every filter `Key=<k>,Values=<v>` must hold (the project tag, and the stage tag of `--stage`)
    want = dict(f[len("Key="):].split(",Values=", 1) for f in after("--tag-filters"))
    rows = [{"ResourceARN": r["arn"], "Tags": [{"Key": k, "Value": v} for k, v in r["tags"].items()]} for r in S["resources"]
            if all(r["tags"].get(k) == v for k, v in want.items())]
    print(json.dumps({"ResourceTagMappingList": rows})); sys.exit(0)
if (svc, op) == ("autoscaling", "describe-auto-scaling-groups"):
    # every group of the Region, or the groups `--auto-scaling-group-names` names (a gone name is left out, as the service does)
    names = after("--auto-scaling-group-names") if "--auto-scaling-group-names" in args else None
    rows = [{"AutoScalingGroupName": g["name"], "Tags": [dict(t, ResourceId=g["name"], ResourceType="auto-scaling-group") for t in g["tags"]]}
            for g in S.get("groups", []) if names is None or g["name"] in names]
    print(json.dumps({"AutoScalingGroups": rows})); sys.exit(0)
if (svc, op) == ("autoscaling", "create-or-update-tags"):
    for spec in after("--tags"):
        t = dict(p.split("=", 1) for p in spec.split(","))
        g = next((g for g in S.get("groups", []) if g["name"] == t["ResourceId"]), None)
        if g is not None and g.get("gone_on_tag"):
            S["groups"] = [x for x in S["groups"] if x is not g]; save()
            sys.stderr.write("An error occurred (ValidationError) when calling the CreateOrUpdateTags operation: AutoScalingGroup name not found\n"); sys.exit(254)
        if g is None or g.get("tag_fail"):
            sys.stderr.write("An error occurred (%s) when calling the CreateOrUpdateTags operation: no\n" % ((g or {}).get("tag_fail") or "ValidationError")); sys.exit(254)
        g["tags"] = [x for x in g["tags"] if x["Key"] != t["Key"]] + [{"Key": t["Key"], "Value": t["Value"], "PropagateAtLaunch": t["PropagateAtLaunch"] == "true"}]
    save(); sys.exit(0)
if (svc, op) == ("resourcegroupstaggingapi", "tag-resources"):
    tags = dict(t.split("=", 1) for t in after("--tags"))
    failed = {}
    for arn in after("--resource-arn-list"):
        for r in S["resources"]:
            if r["arn"] == arn and r.get("fail"):
                failed[arn] = r["fail"]
            elif r["arn"] == arn:
                r["tags"].update(tags)
    save(); print(json.dumps({"FailedResourcesMap": failed})); sys.exit(0)
if (svc, op) == ("kms", "describe-key"):
    key = next((r for r in S["resources"] if r["arn"] == arg("--key-id")), None)
    if key is not None and key.get("describe_error"):
        sys.stderr.write("An error occurred (%s) when calling the DescribeKey operation: no\n" % key["describe_error"]); sys.exit(254)
    if key is None or key.get("key_gone"):
        sys.stderr.write("An error occurred (NotFoundException) when calling the DescribeKey operation: Key '%s' does not exist\n" % arg("--key-id")); sys.exit(254)
    print(json.dumps({"KeyMetadata": {"Arn": key["arn"], "KeyState": key.get("key_state", "Enabled")}})); sys.exit(0)
if (svc, op) == ("logs", "describe-log-groups"):
    pre = arg("--log-group-name-prefix")
    print(json.dumps({"logGroups": [{"logGroupName": g["name"], "arn": g["arn"] + ":*"} for g in S["log_groups"] if g["name"].startswith(pre)]})); sys.exit(0)
if (svc, op) == ("logs", "list-tags-for-resource"):
    arn = arg("--resource-arn")
    print(json.dumps({"tags": next((g["tags"] for g in S["log_groups"] if g["arn"] == arn), {})})); sys.exit(0)
if (svc, op) == ("logs", "tag-resource"):
    arn = arg("--resource-arn")
    tags = dict(t.split("=", 1) for t in arg("--tags").split(","))
    for g in S["log_groups"]:
        if g["arn"] == arn:
            g["tags"].update(tags)
    save(); print("{}"); sys.exit(0)
# Issue 457: customer managed policies, which take tags through IAM only (`tag-policy`), not through the tagging API.
if (svc, op) == ("iam", "list-policies"):
    if arg("--scope") != "Local":
        sys.stderr.write("fake aws: list-policies without --scope Local\n"); sys.exit(252)
    print(json.dumps({"Policies": [{"PolicyName": p["name"], "Arn": p["arn"]} for p in S.get("policies", [])]})); sys.exit(0)
if (svc, op) == ("iam", "list-policy-tags"):
    p = next((p for p in S.get("policies", []) if p["arn"] == arg("--policy-arn")), None)
    if p is None:
        sys.stderr.write("An error occurred (NoSuchEntity) when calling the ListPolicyTags operation: no\n"); sys.exit(254)
    print(json.dumps({"Tags": [{"Key": k, "Value": v} for k, v in p["tags"].items()]})); sys.exit(0)
if (svc, op) == ("iam", "tag-policy"):
    p = next((p for p in S.get("policies", []) if p["arn"] == arg("--policy-arn")), None)
    if p is None or p.get("tag_fail"):
        sys.stderr.write("An error occurred (%s) when calling the TagPolicy operation: no\n" % ((p or {}).get("tag_fail") or "NoSuchEntity")); sys.exit(254)
    for spec in after("--tags"):
        t = dict(x.split("=", 1) for x in spec.split(","))
        p["tags"][t["Key"]] = t["Value"]
    save(); sys.exit(0)
sys.stderr.write("fake aws: unknown call %s %s\n" % (svc, op)); sys.exit(252)
'''


def arn(service: str, rest: str, account: str = fx.TEST["account"], region: str = "us-east-1") -> str:
    return f"arn:aws:{service}:{region}:{account}:{rest}"


def world() -> dict:
    a = fx.TEST["account"]
    return {
        "account": a,
        "resources": [
            {"arn": "arn:aws:s3:::hamh-direct-harness-" + a, "tags": {"project": NEW_PROJECT, "stage": "direct"}},
            {"arn": arn("dynamodb", "table/hamh-direct-harness"), "tags": {"project": NEW_PROJECT, "stage": "direct", "auto-delete": "no"}},
            {"arn": arn("lambda", "function:hamh-direct-control-api"), "tags": {"project": NEW_PROJECT, "stage": "direct", "auto-delete": "yes"}},
            {"arn": "arn:aws:s3:::cah-direct-harness-" + a, "tags": {"project": OLD_PROJECT, "stage": "direct"}},  # COMPAT-CAH-STAGE
            {"arn": arn("sqs", "cah-direct-queue"), "tags": {"project": OLD_PROJECT, "stage": "direct", "auto-delete": "never"}},  # COMPAT-CAH-STAGE
            {"arn": arn("cloudformation", "stack/hamh-direct-network/abc"), "tags": {"project": NEW_PROJECT, "stage": "direct"}},
            {"arn": arn("dynamodb", "table/hamh-direct-harness/stream/2026-01-01T00:00:00.000"), "tags": {"project": NEW_PROJECT, "stage": "direct"}},
        ],
        "log_groups": [
            {"name": "/aws/bedrock-agentcore/runtimes/hamh_direct_worker-abc-DEFAULT", "arn": arn("logs", "log-group:/aws/bedrock-agentcore/runtimes/hamh_direct_worker-abc-DEFAULT"), "tags": {}},
            {"name": "/aws/bedrock-agentcore/runtimes/cah_direct_worker-abc-DEFAULT", "arn": arn("logs", "log-group:/aws/bedrock-agentcore/runtimes/cah_direct_worker-abc-DEFAULT"), "tags": {"auto-delete": "no"}},  # COMPAT-CAH-STAGE
            {"name": "/aws/bedrock-agentcore/runtimes/cah_direct_other-xyz-DEFAULT", "arn": arn("logs", "log-group:/aws/bedrock-agentcore/runtimes/cah_direct_other-xyz-DEFAULT"), "tags": {}},  # COMPAT-CAH-STAGE
            {"name": "/aws/lambda/something-else", "arn": arn("logs", "log-group:/aws/lambda/something-else"), "tags": {}},
        ],
    }


class KeepTagCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="keep-tag-"))
        self.addCleanup(__import__("shutil").rmtree, self.tmp, True)
        self.aws = self.tmp / "aws"
        self.aws.write_text(FAKE_AWS.replace("/usr/bin/env python3", sys.executable, 1))
        self.aws.chmod(0o755)
        self.state = self.tmp / "state.json"
        self.state.write_text(json.dumps(world()))
        self.accounts = fx.write_accounts(self.tmp)

    def run_tool(self, *args: str, **env: str) -> subprocess.CompletedProcess:
        full = {k: v for k, v in os.environ.items() if not k.startswith(("HAMH_", "CAH_")) and k not in ("AWS_PROFILE", "KEEP_REGION")}
        full.update(HAMH_ACCOUNTS_FILE=str(self.accounts), HAMH_AWS_PROFILE=fx.TEST["profile"], KEEP_AWS_BIN=str(self.aws), FAKE_STATE=str(self.state))
        full.update(env)
        return subprocess.run([sys.executable, "-B", str(SCRIPT), *args], capture_output=True, text=True, env=full, timeout=120)  # nosec B603: argument list, no shell

    def calls(self) -> list[dict]:
        p = Path(str(self.state) + ".calls")
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []

    def tags_of(self, arn_: str) -> dict:
        w = json.loads(self.state.read_text())
        return next(r["tags"] for r in w["resources"] + w["log_groups"] if r["arn"] == arn_)


class Plan(KeepTagCase):
    def test_plan_lists_what_it_would_tag_in_both_generations_and_changes_nothing(self) -> None:
        r = self.run_tool("plan")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        for want in ("hamh-direct-harness-", "function:hamh-direct-control-api", "cah-direct-harness-", "hamh_direct_worker-abc-DEFAULT", "cah_direct_other-xyz-DEFAULT"):  # COMPAT-CAH-STAGE
            self.assertIn(want, r.stdout)
        self.assertNotIn("table/hamh-direct-harness\n", r.stdout, "already tagged")
        self.assertNotIn("cah-direct-queue", r.stdout, "auto-delete=never counts as tagged")  # COMPAT-CAH-STAGE
        self.assertNotIn("stack/hamh-direct-network", r.stdout, "stacks are skipped: the tagging API cannot tag them")
        self.assertNotIn("/stream/", r.stdout)
        self.assertNotIn("something-else", r.stdout)
        self.assertFalse([c for c in self.calls() if c["args"][1] in ("tag-resources", "tag-resource")])

    def test_plan_counts_the_generations_apart(self) -> None:
        r = self.run_tool("plan")
        self.assertRegex(r.stdout, r"current names: project resources=\d+")
        self.assertRegex(r.stdout, r"previous names: project resources=\d+")  # COMPAT-CAH-STAGE


class Apply(KeepTagCase):
    def test_apply_tags_every_resource_and_the_runtime_log_groups_of_both_generations(self) -> None:
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        w = json.loads(self.state.read_text())
        for res in w["resources"]:
            if res["arn"].startswith("arn:aws:cloudformation:") or "/stream/" in res["arn"]:
                self.assertNotIn("auto-delete", res["tags"], res["arn"])
            else:
                self.assertIn(res["tags"].get("auto-delete"), ("no", "never"), res["arn"])
        by_name = {g["name"]: g for g in w["log_groups"]}
        self.assertEqual(by_name["/aws/bedrock-agentcore/runtimes/hamh_direct_worker-abc-DEFAULT"]["tags"], {"auto-delete": "no", "project": NEW_PROJECT})
        self.assertEqual(by_name["/aws/bedrock-agentcore/runtimes/cah_direct_other-xyz-DEFAULT"]["tags"], {"auto-delete": "no", "project": OLD_PROJECT})  # COMPAT-CAH-STAGE
        self.assertEqual(by_name["/aws/lambda/something-else"]["tags"], {})

    def test_apply_is_idempotent(self) -> None:
        self.run_tool("apply")
        n = len(self.calls())
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual([c for c in self.calls()[n:] if c["args"][1] in ("tag-resources", "tag-resource")], [])

    def test_calls_carry_the_profile_and_region_of_the_entry_and_the_region_can_be_set(self) -> None:
        self.run_tool("plan", AWS_PROFILE="some-ambient-profile")
        self.assertEqual({c["profile"] for c in self.calls()}, {fx.TEST["profile"]})
        self.assertEqual({c["region"] for c in self.calls()}, {fx.TEST["region"]})
        self.run_tool("plan", KEEP_REGION="us-west-2")
        self.assertIn("us-west-2", {c["region"] for c in self.calls()})


class Verify(KeepTagCase):
    def test_verify_fails_while_a_resource_lacks_the_tag_and_passes_after_apply(self) -> None:
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("MISSING", r.stdout)
        self.run_tool("apply")
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn("MISSING", r.stdout)

    def test_verify_fails_when_the_previous_generation_alone_lacks_the_tag(self) -> None:
        w = json.loads(self.state.read_text())
        w["resources"] = [r for r in w["resources"] if r["tags"].get("project") == OLD_PROJECT and r["tags"].get("auto-delete") is None]
        w["log_groups"] = []
        self.state.write_text(json.dumps(w))
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("cah-direct-harness-", r.stdout)  # COMPAT-CAH-STAGE

    def test_verify_fails_when_it_finds_no_project_resource_in_either_generation(self) -> None:
        self.state.write_text(json.dumps({"account": fx.TEST["account"], "resources": [], "log_groups": []}))
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("no project resource", r.stdout + r.stderr)


class Untaggable(KeepTagCase):
    """A KMS key that waits for deletion cannot take a tag, and the tag index keeps an entry for a deleted resource for a while: both count as skipped, not failed."""

    KEY = arn("kms", "key/0a1b2c3d-0000-4000-8000-00000000aaaa")
    SUBNET = arn("ec2", "subnet/subnet-0000000000000000a")
    PENDING = {"ErrorCode": "InvalidParameterException", "ErrorMessage": "KMSInvalidStateException: " + KEY + " is pending deletion."}
    STALE = {"ErrorCode": "InvalidSubnetID.NotFound", "ErrorMessage": "The subnet ID 'subnet-0000000000000000a' does not exist"}

    def add(self, *rows: dict) -> None:
        w = json.loads(self.state.read_text())
        w["resources"] += list(rows)
        self.state.write_text(json.dumps(w))

    def tagged_arns(self) -> list:
        return [a for c in self.calls() if c["args"][1] == "tag-resources" for a in c["args"][c["args"].index("--resource-arn-list") + 1:c["args"].index("--tags")]]

    def summary(self, out: str) -> str:
        return next(line for line in out.splitlines() if line.startswith("tagged="))

    def test_a_key_pending_deletion_is_skipped_in_every_mode_and_never_sent_to_the_tagging_api(self) -> None:
        self.add({"arn": self.KEY, "tags": {"project": NEW_PROJECT}, "key_state": "PendingDeletion", "fail": self.PENDING})
        r = self.run_tool("plan")
        self.assertNotIn("would tag " + self.KEY, r.stdout)
        self.assertIn("skipped=3", r.stdout, "the stack, the stream and the key")
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn(self.KEY, self.tagged_arns())
        self.assertIn("failed=0", self.summary(r.stdout))
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn("MISSING", r.stdout)

    def test_a_key_kms_no_longer_knows_is_skipped(self) -> None:
        self.add({"arn": self.KEY, "tags": {"project": NEW_PROJECT}, "key_gone": True, "fail": {"ErrorCode": "NotFoundException", "ErrorMessage": "key does not exist"}})
        r = self.run_tool("verify")
        self.assertNotIn("MISSING " + self.KEY, r.stdout)
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn(self.KEY, self.tagged_arns())

    def test_an_enabled_key_is_still_tagged(self) -> None:
        self.add({"arn": self.KEY, "tags": {"project": NEW_PROJECT}, "key_state": "Enabled"})
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn(self.KEY, self.tagged_arns())
        self.assertEqual(json.loads(self.state.read_text())["resources"][-1]["tags"].get("auto-delete"), "no")

    def test_a_stale_tag_index_entry_counts_as_skipped_not_failed(self) -> None:
        self.add({"arn": self.SUBNET, "tags": {"project": NEW_PROJECT}, "fail": self.STALE})
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        line = self.summary(r.stdout)
        self.assertIn("failed=0", line)
        self.assertIn("skipped=1", line)
        self.assertIn("SKIPPED " + self.SUBNET + " InvalidSubnetID.NotFound", r.stdout)
        self.assertNotIn("FAILED", r.stdout)

    def test_a_key_scheduled_for_deletion_after_the_state_was_read_counts_as_skipped(self) -> None:
        self.add({"arn": self.KEY, "tags": {"project": NEW_PROJECT}, "key_state": "Enabled", "fail": self.PENDING})
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("failed=0", self.summary(r.stdout))
        self.assertIn("SKIPPED " + self.KEY, r.stdout)

    def test_a_key_whose_state_cannot_be_read_is_still_sent_to_the_tagging_api(self) -> None:
        self.add({"arn": self.KEY, "tags": {"project": NEW_PROJECT}, "describe_error": "AccessDeniedException"})
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn(self.KEY, self.tagged_arns())

    def test_a_pending_deletion_message_on_an_arn_that_is_no_kms_key_still_fails(self) -> None:
        self.add({"arn": self.SUBNET, "tags": {"project": NEW_PROJECT}, "fail": {"ErrorCode": "InvalidParameterException", "ErrorMessage": "resource is pending deletion"}})
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("FAILED " + self.SUBNET, r.stdout)

    def test_any_other_failure_still_fails(self) -> None:
        self.add({"arn": self.SUBNET, "tags": {"project": NEW_PROJECT}, "fail": {"ErrorCode": "AccessDeniedException", "ErrorMessage": "not allowed"}})
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("failed=1", self.summary(r.stdout))
        self.assertIn("FAILED " + self.SUBNET, r.stdout)


class Refusals(KeepTagCase):
    def test_it_refuses_when_sts_answers_with_another_account(self) -> None:
        r = self.run_tool("apply", FAKE_ACCOUNT="999900001111")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("refusing", r.stderr + r.stdout)
        self.assertEqual([c for c in self.calls() if c["args"][1] in ("tag-resources", "tag-resource", "get-resources")], [])

    def test_it_refuses_an_entry_that_is_not_a_test_account(self) -> None:
        r = self.run_tool("apply", HAMH_AWS_PROFILE=fx.ACTIVE["profile"])
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("test", r.stderr + r.stdout)
        self.assertEqual(self.calls(), [])

    def test_an_unknown_mode_is_a_usage_error(self) -> None:
        r = self.run_tool("bogus")
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)

    def test_an_unknown_profile_is_refused_before_any_call(self) -> None:
        r = self.run_tool("plan", HAMH_AWS_PROFILE="nope")
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.calls(), [])


class I494Base(KeepTagCase):
    """Issue 494: the AgentCore managed-instance groups of a stage (Auto Scaling groups the service makes for a capacity provider), which no AgentCore property tags."""

    PREFIX = "agentcore-managed-instances-"
    MISSING = PREFIX + "hamh_direct_instances_0a1b2c3d-AbCdEfGhIj"
    KEPT = PREFIX + "hamh_direct_instances_0a1b2c3d-KkKkKkKkKk"
    NO_PROPAGATE = PREFIX + "hamh_direct_instances_0a1b2c3d-PpPpPpPpPp"
    OLD = PREFIX + "cah_direct_instances_0a1b2c3d-OoOoOoOoOo"  # COMPAT-CAH-STAGE: a group of the previous names
    OTHER_STAGE = PREFIX + "hamh_other_instances_0a1b2c3d-XxXxXxXxXx"
    FOREIGN = PREFIX + "someone_direct_instances_0a1b2c3d-FfFfFfFfFf"
    WEB = "web-tier-asg"

    def setUp(self) -> None:
        super().setUp()
        w = json.loads(self.state.read_text())
        w["groups"] = [
            {"name": self.MISSING, "tags": [{"Key": "bedrock-agentcore:capacity-provider-id", "Value": "x", "PropagateAtLaunch": False}]},
            {"name": self.KEPT, "tags": [{"Key": "auto-delete", "Value": "no", "PropagateAtLaunch": True}]},
            {"name": self.NO_PROPAGATE, "tags": [{"Key": "auto-delete", "Value": "no", "PropagateAtLaunch": False}]},
            {"name": self.OLD, "tags": []},
            {"name": self.OTHER_STAGE, "tags": []},
            {"name": self.FOREIGN, "tags": []},
            {"name": self.WEB, "tags": []},
        ]
        self.state.write_text(json.dumps(w))

    def edit(self, change) -> None:
        w = json.loads(self.state.read_text())
        change(w)
        self.state.write_text(json.dumps(w))

    def group(self, w: dict, name: str) -> dict:
        return next(g for g in w["groups"] if g["name"] == name)

    def group_tags(self, name: str) -> list:
        return self.group(json.loads(self.state.read_text()), name)["tags"]

    def group_tag_calls(self) -> list:
        return [c["args"] for c in self.calls() if c["args"][:2] == ["autoscaling", "create-or-update-tags"]]

    def tag_specs(self) -> list:
        """The `--tags` values of every create-or-update-tags call, one list per call."""
        return [a[a.index("--tags") + 1:a.index("--region")] for a in self.group_tag_calls()]

    @staticmethod
    def spec(name: str) -> str:
        return f"ResourceId={name},ResourceType=auto-scaling-group,Key=auto-delete,Value=no,PropagateAtLaunch=true"

    def summary(self, out: str) -> str:
        return next(line for line in out.splitlines() if line.startswith("tagged="))


class I494Groups(I494Base):
    TO_TAG = (I494Base.MISSING, I494Base.NO_PROPAGATE, I494Base.OLD, I494Base.OTHER_STAGE)

    def test_i494_apply_tags_each_group_once_with_the_keep_tag_alone_and_propagate_at_launch(self) -> None:
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(sorted(self.tag_specs()), sorted([self.spec(n)] for n in self.TO_TAG),
                         "one call per group to tag, with exactly the keep tag; none for the kept group or a group not of the project")
        for name in self.TO_TAG:
            tags = {t["Key"]: t for t in self.group_tags(name)}
            self.assertEqual(tags["auto-delete"], {"Key": "auto-delete", "Value": "no", "PropagateAtLaunch": True}, name)
            self.assertNotIn("project", tags, "teardown counts what carries project and stage: the group gets the keep tag alone")
            self.assertNotIn("stage", tags)
        for name in (self.FOREIGN, self.WEB):
            self.assertEqual(self.group_tags(name), [], name)
        self.assertIn(" groups=4 ", self.summary(r.stdout))

    def test_i494_verify_names_each_group_missing_before_apply_and_passes_after(self) -> None:
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        for name in self.TO_TAG:
            self.assertIn("MISSING " + name, r.stdout)
        for name in (self.KEPT, self.FOREIGN, self.WEB):
            self.assertNotIn(name, r.stdout)
        self.run_tool("apply")
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn("MISSING", r.stdout)

    def test_i494_verify_fails_for_a_kept_group_whose_tag_does_not_propagate(self) -> None:
        def only_groups(w: dict) -> None:
            w["resources"] = [r for r in w["resources"] if r["tags"].get("auto-delete") in ("no", "never")]
            w["log_groups"] = []
            w["groups"] = [g for g in w["groups"] if g["name"] in (self.KEPT, self.NO_PROPAGATE)]
        self.edit(only_groups)
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("MISSING " + self.NO_PROPAGATE, r.stdout)
        self.assertNotIn(self.KEPT, r.stdout)

    def test_i494_verify_counts_the_groups_as_found(self) -> None:
        def kept_group_only(w: dict) -> None:
            w["resources"], w["log_groups"] = [], []
            w["groups"] = [g for g in w["groups"] if g["name"] == self.KEPT]
        self.edit(kept_group_only)
        r = self.run_tool("verify")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertNotIn("no project resource", r.stdout + r.stderr)

    def test_i494_plan_lists_the_groups_and_tags_nothing(self) -> None:
        r = self.run_tool("plan")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        for name in self.TO_TAG:
            self.assertIn("would tag " + name, r.stdout)
        for name in (self.KEPT, self.FOREIGN, self.WEB):
            self.assertNotIn(name, r.stdout)
        self.assertEqual(self.group_tag_calls(), [])
        self.assertEqual([c for c in self.calls() if c["args"][1] in ("tag-resources", "tag-resource")], [])

    def test_i494_the_summary_keeps_its_fields_and_adds_the_group_counts_after_them(self) -> None:
        r = self.run_tool("plan")
        self.assertRegex(r.stdout, r"current names: project resources=\d+ runtime-log-groups=\d+ to-tag=\d+ log-groups-to-tag=\d+ "
                                   r"managed-instance-groups=4 groups-to-tag=3;")
        self.assertRegex(r.stdout, r"previous names: project resources=\d+ runtime-log-groups=\d+ to-tag=\d+ log-groups-to-tag=\d+ "  # COMPAT-CAH-STAGE
                                   r"managed-instance-groups=1 groups-to-tag=1;")
        self.assertRegex(r.stdout, r"; already-tagged=\d+ skipped=\d+\n")
        r = self.run_tool("apply")
        self.assertRegex(self.summary(r.stdout), r"^tagged=\d+ skipped=0 failed=0 runtime-log-groups=\d+ groups=4 groups-skipped=0 groups-failed=0$")

    def test_i494_a_group_that_is_gone_when_it_is_tagged_is_skipped(self) -> None:
        self.edit(lambda w: self.group(w, self.MISSING).update(gone_on_tag=True))
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("SKIPPED " + self.MISSING, r.stdout)
        self.assertNotIn("FAILED", r.stdout)
        self.assertRegex(self.summary(r.stdout), r" groups=3 groups-skipped=1 groups-failed=0$")
        reads = [c["args"] for c in self.calls() if c["args"][:2] == ["autoscaling", "describe-auto-scaling-groups"] and "--auto-scaling-group-names" in c["args"]]
        self.assertEqual([a[a.index("--auto-scaling-group-names") + 1] for a in reads], [self.MISSING], "the group is read again by name")

    def test_i494_a_group_whose_tag_fails_otherwise_fails_the_apply(self) -> None:
        self.edit(lambda w: self.group(w, self.MISSING).update(tag_fail="AccessDenied"))
        r = self.run_tool("apply")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("FAILED " + self.MISSING, r.stdout)
        self.assertEqual({t["Key"]: t["Value"] for t in self.group_tags(self.OLD)}.get("auto-delete"), "no", "the other groups are still tagged")


class G15Policy(KeepTagCase):
    """Issue 457: the delivery stack's customer managed policy `hamh-<stage>-repo-gateway-follow-up` takes no tag from
    CloudFormation and is not in the tagging API's index, so the keep step reads the customer managed policies by name (`<first word>-<stage>-`
    of either generation) and tags each with `iam tag-policy`. A policy of another stage or name is left alone, and the counts stand on a
    line of their own, so the summary lines of before keep their bytes."""

    def setUp(self) -> None:
        super().setUp()
        w = json.loads(self.state.read_text())
        acct = fx.TEST["account"]
        w["policies"] = [
            {"name": "hamh-direct-repo-gateway-follow-up", "arn": f"arn:aws:iam::{acct}:policy/hamh-direct-repo-gateway-follow-up", "tags": {}},
            {"name": "hamh-other-repo-gateway-follow-up", "arn": f"arn:aws:iam::{acct}:policy/hamh-other-repo-gateway-follow-up", "tags": {}},
            {"name": "someone-elses", "arn": f"arn:aws:iam::{acct}:policy/someone-elses", "tags": {}},
        ]
        self.state.write_text(json.dumps(w))

    def policy_tags(self) -> dict:
        return {p["name"]: p["tags"] for p in json.loads(self.state.read_text())["policies"]}

    def test_g15_the_stages_policy_is_planned_tagged_and_verified(self) -> None:
        r = self.run_tool("plan", "--stage", "direct")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("would tag arn:aws:iam::%s:policy/hamh-direct-repo-gateway-follow-up" % fx.TEST["account"], r.stdout)
        self.assertNotIn("hamh-other-repo-gateway-follow-up", r.stdout)
        self.assertIn("managed-policies=1 policies-to-tag=1", r.stdout)
        r = self.run_tool("verify", "--stage", "direct")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("MISSING arn:aws:iam::%s:policy/hamh-direct-repo-gateway-follow-up" % fx.TEST["account"], r.stdout)
        r = self.run_tool("apply", "--stage", "direct")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("policies-tagged=1 policies-failed=0", r.stdout)
        tags = self.policy_tags()
        self.assertEqual(tags["hamh-direct-repo-gateway-follow-up"], {"auto-delete": "no"})
        self.assertEqual(tags["hamh-other-repo-gateway-follow-up"], {})
        self.assertEqual(tags["someone-elses"], {})
        tag_calls = [c["args"] for c in self.calls() if c["args"][:2] == ["iam", "tag-policy"]]
        self.assertEqual(len(tag_calls), 1)
        self.assertIn("Key=auto-delete,Value=no", tag_calls[0])
        r = self.run_tool("verify", "--stage", "direct")
        self.assertNotIn("MISSING arn:aws:iam", r.stdout)

    def test_g15_a_policy_whose_tag_fails_fails_the_apply(self) -> None:
        w = json.loads(self.state.read_text())
        w["policies"][0]["tag_fail"] = "AccessDenied"
        self.state.write_text(json.dumps(w))
        r = self.run_tool("apply", "--stage", "direct")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("policies-tagged=0 policies-failed=1", r.stdout)
        self.assertIn("FAILED arn:aws:iam::%s:policy/hamh-direct-repo-gateway-follow-up" % fx.TEST["account"], r.stdout)


class I494Stage(I494Base):
    """`--stage S` limits every read to stage S of both generations of names."""

    def setUp(self) -> None:
        super().setUp()

        def other_stage(w: dict) -> None:
            w["resources"].append({"arn": arn("lambda", "function:hamh-other-control-api"), "tags": {"project": NEW_PROJECT, "stage": "other"}})
            w["log_groups"].append({"name": "/aws/bedrock-agentcore/runtimes/hamh_other_worker-xyz-DEFAULT",
                                    "arn": arn("logs", "log-group:/aws/bedrock-agentcore/runtimes/hamh_other_worker-xyz-DEFAULT"), "tags": {}})
        self.edit(other_stage)

    def test_i494_stage_limits_every_read_to_that_stage(self) -> None:
        r = self.run_tool("plan", "--stage", "direct")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        filters = [c["args"][c["args"].index("--tag-filters") + 1:c["args"].index("--region")] for c in self.calls() if c["args"][1] == "get-resources"]
        self.assertEqual(filters, [[f"Key=project,Values={NEW_PROJECT}", "Key=stage,Values=direct"],
                                   [f"Key=project,Values={OLD_PROJECT}", "Key=stage,Values=direct"]])
        prefixes = [c["args"][c["args"].index("--log-group-name-prefix") + 1] for c in self.calls() if c["args"][1] == "describe-log-groups"]
        self.assertEqual(prefixes, ["/aws/bedrock-agentcore/runtimes/hamh_direct_", "/aws/bedrock-agentcore/runtimes/cah_direct_"])  # COMPAT-CAH-STAGE
        for name in ("hamh-other-control-api", "hamh_other_worker-xyz-DEFAULT", self.OTHER_STAGE):
            self.assertNotIn(name, r.stdout)
        self.assertIn("would tag " + self.MISSING, r.stdout)
        self.assertRegex(r.stdout, r"current names: .* managed-instance-groups=3 groups-to-tag=2;")

    def test_i494_apply_of_one_stage_tags_nothing_of_another(self) -> None:
        r = self.run_tool("apply", "--stage", "direct")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        w = json.loads(self.state.read_text())
        self.assertNotIn("auto-delete", next(x for x in w["resources"] if x["arn"].endswith("hamh-other-control-api"))["tags"])
        self.assertEqual(next(x for x in w["log_groups"] if x["name"].endswith("hamh_other_worker-xyz-DEFAULT"))["tags"], {})
        self.assertEqual(self.group_tags(self.OTHER_STAGE), [])
        self.assertEqual(sorted(self.tag_specs()), sorted([self.spec(n)] for n in (self.MISSING, self.NO_PROPAGATE, self.OLD)))
        r = self.run_tool("verify", "--stage", "direct")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("MISSING", self.run_tool("verify").stdout, "the other stage is still to tag without --stage")

    def test_i494_a_bad_stage_is_a_usage_error_before_any_aws_call(self) -> None:
        for args in (("plan", "--stage"), ("apply", "--stage", "Not_A_Stage"), ("verify", "--stage", "aws"), ("apply", "--stage", ""),
                     ("apply", "--bogus"), ("apply", "--stage", "direct", "extra")):
            with self.subTest(args=args):
                r = self.run_tool(*args)
                self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
                self.assertIn("usage: keep_tag.py plan|apply|verify [--stage <name>]", r.stderr)
                self.assertEqual(self.calls(), [])

    def test_i494_sts_still_comes_first_and_another_account_reads_no_group(self) -> None:
        r = self.run_tool("apply", "--stage", "direct", FAKE_ACCOUNT="9999" + "0000" + "1111")  # another account, built at run time
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("refusing", r.stderr + r.stdout)
        self.assertEqual([c["args"][:2] for c in self.calls()], [["sts", "get-caller-identity"]])


class OlderPython(unittest.TestCase):
    """The script starts with the bare `python3` of the host, which can be 3.7 on a build host: it uses no string method that arrived in Python 3.9."""

    def load(self):
        spec = importlib.util.spec_from_file_location("keep_tag_under_test", SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def test_the_script_calls_no_string_method_of_python_3_9(self) -> None:
        tree = ast.parse(SCRIPT.read_text(encoding="utf-8"), feature_version=(3, 7))
        used = sorted({node.attr for node in ast.walk(tree) if isinstance(node, ast.Attribute) and node.attr in ("removesuffix", "removeprefix")})
        self.assertEqual(used, [], "str.removesuffix and str.removeprefix need Python 3.9; a host whose python3 is 3.7 stops with AttributeError before it tags anything")

    def test_a_log_group_arn_loses_its_wildcard_suffix_with_a_str_that_has_no_3_9_methods(self) -> None:
        class OlderStr(str):
            """A str as Python 3.8 has it: no removesuffix and no removeprefix."""
            removesuffix = None
            removeprefix = None

        module = self.load()
        group = "arn:aws:logs:us-east-1:111111111111:log-group:/aws/bedrock-agentcore/runtimes/hamh_direct_abc-DEFAULT"
        asked = []

        def fake_aws(profile, region, *args):
            if args[:2] == ("logs", "describe-log-groups"):
                return {"logGroups": [{"arn": OlderStr(group + ":*")}, {"arn": OlderStr(group + "-two")}]}
            asked.append(args[-1])
            return {"tags": {"project": NEW_PROJECT}}

        module.aws = fake_aws
        found = module.runtime_log_groups("a-profile", "us-east-1", "hamh")
        self.assertEqual([arn for arn, _ in found], [group, group + "-two"], "the wildcard suffix goes, an ARN without it stays as it is")
        self.assertEqual(asked, [group, group + "-two"], "the tags are read for the ARN without the suffix")


class NoNamesOfTheMaintainers(unittest.TestCase):
    def test_the_tool_holds_no_account_number_and_no_profile_name(self) -> None:
        text = SCRIPT.read_text(encoding="utf-8")
        self.assertEqual(re.findall(r"(?<!\d)\d{12}(?!\d)", text), [], "an account number")


if __name__ == "__main__":
    unittest.main()
