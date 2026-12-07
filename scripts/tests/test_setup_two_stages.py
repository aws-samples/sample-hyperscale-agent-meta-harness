"""Issue 1168 review: `setup.sh --teardown --stage qa2` beside a deployed stage direct, in the stand-in AWS world of setup_fake_aws.py.

The account holds stage direct (nine stacks, its buckets, log groups, parameters, runtimes, VPC and settings record), stage qa2 (the same under its own names, with
ids of its own) and the setup runner that both share. The plan (`--dry-run`) and the teardown of qa2 name and touch only the names of qa2 (hamh-qa2-*, hamh_qa2_*,
/hamh/qa2/, the deploy lock /hamh/qa2/deploy-lock), and the result names what it kept of direct and why. The runner is the account's, not a stage's: a teardown of
qa2 while another stage of the account is there keeps it, because a later update of that stage runs through it. No live AWS account was used.
"""

from __future__ import annotations

import json
import re
import unittest

from setup_fake_aws import ACCOUNT, QA2, qa2
from test_setup_teardown_local import ORDER, TEAR, TeardownBase

DIRECT = [f"hamh-direct-{n}" for n in ORDER]
QA2_STACKS = [f"hamh-{QA2}-{n}" for n in ORDER]
QA2_TEAR = (*TEAR, "--stage", QA2)
RUNNER = "hamh-setup-runner"
RUNNER_BUCKET = f"hamh-setup-{ACCOUNT}-us-east-1"


def direct_names(world: dict) -> dict:
    """Every name of stage direct in the world: stacks, buckets, log groups, parameters, runtimes, VPCs, state machines and rules."""
    def ours(name: str) -> bool:
        return bool(re.search(r"hamh[-_/]direct([-_/]|$)", name))
    return {
        "stacks": sorted(n for n, st in world["stacks"].items() if ours(n) and st["status"] != "DELETE_COMPLETE_RETAINED"),
        "buckets": sorted(b for b in world.get("buckets", {}) if ours(b)),
        "log_groups": sorted(g["name"] for g in world.get("log_groups", []) if ours(g["name"])),
        "params": sorted(p for p in world.get("params", {}) if ours(p)),
        "vpcs": sorted((world.get("ec2") or {}).get("vpcs", {})),
        "machines": sorted(m for m in world.get("machines", {}) if ours(m)),
    }


class Qa2BesideDirect(TeardownBase):
    def setUp(self) -> None:
        super().setUp()
        self.set_scenario(stage_deployed=True, qa2_stage_deployed=True, runner_present=True, bootstrap_present=True, nine_stacks=True)
        self.open_world().save()  # the world as the scenario makes it, before any call

    def qa2_calls(self) -> list:
        """The calls that change the account, with every argument joined."""
        return [" ".join(c) for c in self.normalized_calls() if self.is_change(c)]

    @staticmethod
    def is_change(c: list) -> bool:
        return c[:2] in (["cloudformation", "delete-stack"], ["s3api", "delete-objects"], ["s3", "rm"], ["events", "disable-rule"], ["logs", "delete-log-group"],
                         ["ssm", "delete-parameter"], ["ssm", "delete-parameters"], ["bedrock-agentcore-control", "delete-agent-runtime"], ["ec2", "delete-vpc"],
                         ["kms", "schedule-key-deletion"], ["secretsmanager", "delete-secret"], ["stepfunctions", "delete-state-machine"])

    def test_the_world_holds_both_stages_and_the_runner(self) -> None:
        w = self.world()
        self.assertEqual(sorted(n for n in w["stacks"] if n.startswith("hamh-direct-")), sorted(DIRECT))
        self.assertEqual(sorted(n for n in w["stacks"] if n.startswith(f"hamh-{QA2}-")), sorted(QA2_STACKS))
        self.assertIn(RUNNER, w["stacks"])

    def test_the_plan_of_qa2_names_only_the_names_of_qa2(self) -> None:
        before = self.world()
        p = self.run_full(*QA2_TEAR, "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.mutations(), [])
        self.assertEqual(self.world()["stacks"].keys(), before["stacks"].keys())
        plan = p.stdout
        for name in QA2_STACKS:
            self.assertIn(name, plan)
        self.assertNotRegex(plan, r"hamh[-_/]direct[-_/]", "the plan of qa2 names nothing of direct")
        self.assertIn(f"/hamh/{QA2}/", plan)
        self.assertIn(f"The runner stack {RUNNER} and its bucket stay: stage direct still uses them", plan)

    def test_the_teardown_of_qa2_touches_only_the_names_of_qa2_and_keeps_direct_and_the_runner(self) -> None:
        before = direct_names(self.world())
        self.assertEqual(len(before["stacks"]), 9)
        self.assertTrue(before["buckets"] and before["log_groups"] and before["params"])
        p = self.run_full(*QA2_TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(sorted(self.delete_order()), sorted(QA2_STACKS), "only the stacks of qa2 are deleted")
        after = self.world()
        self.assertEqual(sorted(n for n, st in after["stacks"].items() if n.startswith(f"hamh-{QA2}-") and st["status"] != "DELETE_COMPLETE_RETAINED"), [])
        self.assertEqual({k: v for k, v in direct_names(after).items() if k != "vpcs"}, {k: v for k, v in before.items() if k != "vpcs"})
        self.assertIn(qa2("vpc-0abc1234"), before["vpcs"])
        self.assertIn("vpc-0abc1234", direct_names(after)["vpcs"], "the VPC of direct is there")
        self.assertIn(RUNNER, after["stacks"], "the runner, which stage direct needs for its updates, is kept")
        self.assertIn(RUNNER_BUCKET, after.get("buckets", {}))
        for call in self.qa2_calls():
            self.assertNotRegex(call, r"hamh[-_/]direct([-_/ ]|$)|stage=direct\b|hamh-setup-", call)
        lock = [" ".join(c) for c in self.normalized_calls() if "deploy-lock" in " ".join(c)]
        self.assertTrue(lock, "the teardown looks at a deploy lock")
        self.assertTrue(all(f"/hamh/{QA2}/deploy-lock" in c for c in lock), lock)
        self.assertRegex(p.stdout, rf"(?m)^TEARDOWN-INVENTORY 0 stacks stage={QA2} runner=kept")
        kept = [ln for ln in p.stdout.splitlines() if ln.startswith("kept:")]
        self.assertTrue(any(RUNNER in ln and "direct" in ln for ln in kept), "\n".join(kept) or p.stdout[-2000:])


class TheLastStage(TeardownBase):
    """The runner is kept only while another stage is there: the teardown of the last stage removes it, and a list of the stacks that fails keeps it."""

    def test_the_teardown_of_the_only_stage_removes_the_runner(self) -> None:
        self.set_scenario(qa2_stage_deployed=True, runner_present=True, bootstrap_present=True, nine_stacks=True)
        p = self.run_full(*QA2_TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(RUNNER, self.delete_order())
        self.assertRegex(p.stdout, rf"(?m)^TEARDOWN-INVENTORY 0 stacks stage={QA2} runner=none")

    def test_a_list_of_the_stacks_that_fails_keeps_the_runner(self) -> None:
        # the stacks the teardown lists for its own stage answer; the list of every hamh- stack that looks for another stage is denied
        fault = {"match": "starts_with(StackName,'hamh-')].[StackName]", "stderr": "An error occurred (AccessDeniedException) when calling the operation: denied",
                 "exit": 254, "times": 10 ** 6, "after": 0}
        self.set_scenario(qa2_stage_deployed=True, runner_present=True, bootstrap_present=True, nine_stacks=True, faults=[fault])
        p = self.run_full(*QA2_TEAR, "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn(f"stack {RUNNER} and its bucket (the runner, deleted first", p.stdout)
        self.assertIn(f"The runner stack {RUNNER} and its bucket stay: stage (a stage this teardown could not list)", p.stdout)


if __name__ == "__main__":
    unittest.main()
