"""Issue 1343, setup's half: `./setup.sh --update` recovers the stage's own runtimes stack from UPDATE_ROLLBACK_FAILED, then goes on with the update.

On a live stage, CloudFormation could not roll the runtimes stack back while a new runtime version was still UPDATING, and the stack ended in
UPDATE_ROLLBACK_FAILED; the update stopped with the refusal of a stage that is not healthy. These rows run the real `setup.sh` from a stand-in checkout
against the stand-in AWS CLI (setup_fake_aws.py, no AWS call), as the other `test_setup_*` suites do:
- the update waits while a runtime version reads UPDATING (progress lines), runs `continue-update-rollback` once with nothing to skip, waits for
  UPDATE_ROLLBACK_COMPLETE, reads the stage again and goes on to the build;
- still UPDATING past the bound gives one sentence (stack, status, blocking resource, next step) and exit 7, with no `continue-update-rollback`;
- a rollback that fails again gives that sentence and exit 5;
- `--dry-run` (and `--preflight-only`) change nothing and name the recovery;
- a resource is skipped only by the rule of the stage's own state (a `live` endpoint that reads READY on the version the stage served before the update);
  any other resource is never skipped;
- another stage stack in UPDATE_ROLLBACK_FAILED keeps today's refusal.
"""

from __future__ import annotations

import unittest

import setup_fake_aws
from test_setup_update_scenarios import REAL_REGISTRY, ScenarioBase

STACK = "hamh-direct-runtimes"
RID = setup_fake_aws.RUNTIME_ID
CR = "WorkerPythonMmdsV2A1B2C3D4"
REASON = "Agent version 149 must be in READY status. Current status: UPDATING. (Status Code: 409)"


class RecoveryBase(ScenarioBase):
    def failed_stage(self, *, updating: int = 2, failed: list | None = None, retry: str = "complete", live: dict | None = None,
                     served: str = "148") -> None:
        """A deployed stage of nine stacks whose runtimes stack ended in UPDATE_ROLLBACK_FAILED: version 149 of the worker runtime reads UPDATING for
        `updating` looks, the rows of `failed` are the resources whose rollback failed (logical id, type, reason), `retry` is what continue-update-rollback
        does (`complete` or `fail`), `live` the answer of the live endpoint, and `served` the version the stack's last good deploy output (WorkerPythonVersion)."""
        self.set_scenario(nine_stacks=True)
        self.deployed()
        w = self.open_world()
        st = w.w["stacks"][STACK]
        st["status"] = "UPDATE_ROLLBACK_FAILED"
        st["outputs"].update(WorkerPythonRuntimeId=RID, WorkerPythonVersion=served)
        st["rollback"] = {"failed": failed if failed is not None else [[CR, "Custom::AWS", REASON]], "retry": retry}
        rt = w.w["runtimes"][RID]
        rt["version_status"] = {"149": {"status": "UPDATING", "looks": updating, "then": "READY"}}
        rt["latest"] = "149"
        rt["live"] = live or {"liveVersion": served, "status": "READY"}
        # the failed update's deploy wrote the stage's record with status deploying before its first stack change, and never finished it
        params = w.w.setdefault("params", {})
        if "/hamh/direct/settings" in params:
            params["/hamh/direct/settings"] = params["/hamh/direct/settings"].replace("status=deployed", "status=deploying")
        w.save()

    def recover_calls(self) -> list:
        return [c for c in self.normalized_calls() if c[:2] == ["cloudformation", "continue-update-rollback"]]

    def status(self) -> str:
        return self.world()["stacks"][STACK]["status"]



class RecoveryCase(RecoveryBase):
    def test_i1343_update_waits_while_updating_recovers_once_and_goes_on_to_the_build(self) -> None:
        self.failed_stage(updating=2)
        builds = self.count_calls("codebuild", "start-build")
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.recover_calls()
        self.assertEqual(len(calls), 1, calls)
        self.assertNotIn("--resources-to-skip", calls[0], "nothing is skipped by default")
        self.assertNotIn(self.status(), ("UPDATE_ROLLBACK_FAILED", "UPDATE_ROLLBACK_COMPLETE"), "the update deployed on the recovered stack")
        self.assertEqual(self.count_calls("codebuild", "start-build"), builds + 1, "the update went on to the build")
        out = p.stdout
        self.assertIn(f"The stack {STACK} is UPDATE_ROLLBACK_FAILED: the rollback of {CR} (Custom::AWS) failed: {REASON}", out)
        self.assertIn(f"Waiting for version 149 of the runtime {RID} to leave UPDATING before the rollback goes on", out)
        self.assertIn(f"ok    version 149 of the runtime {RID} is READY", out)
        self.assertIn(f"Continuing the rollback of {STACK} (continue-update-rollback, no resource skipped)", out)
        self.assertIn(f"ok    the stack {STACK} is UPDATE_ROLLBACK_COMPLETE: it holds the stage as it was before the failed update", out)
        self.assert_order(["bedrock-agentcore-control", "get-agent-runtime"], ["cloudformation", "continue-update-rollback"], ["codebuild", "start-build"])

    def test_i1343_still_updating_past_the_bound_is_exit_7_with_one_sentence_and_no_recovery(self) -> None:
        self.failed_stage(updating=1000)
        before = len(self.mutations())
        p = self.run_full(*self.UPDATE, HAMH_SETUP_STACK_LOOKS="3")
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertEqual(self.recover_calls(), [])
        self.assertEqual(len(self.mutations()), before, "nothing was changed")
        self.assertIn(f"the stack {STACK} is UPDATE_ROLLBACK_FAILED and its rollback cannot go on yet: version 149 of the runtime {RID} is still UPDATING "
                      f"after 3 looks, and the rollback of {CR} (Custom::AWS) failed: {REASON}. "
                      "Wait until that version leaves UPDATING, then run ./setup.sh --update again.", self.flat(p))
        self.assertEqual(self.status(), "UPDATE_ROLLBACK_FAILED")

    def test_i1343_a_rollback_that_fails_again_is_exit_5_with_one_sentence(self) -> None:
        self.failed_stage(updating=0, retry="fail")
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertEqual(len(self.recover_calls()), 1)
        self.assertEqual(self.count_calls("codebuild", "start-build"), 1, "no build of the update, only the full setup's")
        self.assertIn(f"the stack {STACK} is UPDATE_ROLLBACK_FAILED again after continue-update-rollback: the rollback of {CR} (Custom::AWS) failed: {REASON}. "
                      f"Look at {CR} in the CloudFormation console", self.flat(p))

    def test_i1343_dry_run_and_preflight_only_change_nothing_and_name_the_recovery(self) -> None:
        self.failed_stage(updating=50)
        for extra in ("--dry-run", "--preflight-only"):
            with self.subTest(extra=extra):
                before = len(self.mutations())
                p = self.run_full("--update", "--profile", "work", "--region", "us-east-1", extra)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertEqual(self.recover_calls(), [])
                self.assertEqual(len(self.mutations()), before)
                self.assertEqual(self.status(), "UPDATE_ROLLBACK_FAILED")
                self.assertIn(f"The update would first recover the stack {STACK} from UPDATE_ROLLBACK_FAILED: wait while version 149 of the runtime {RID} "
                              "is UPDATING, run continue-update-rollback once (no resource skipped) and wait for UPDATE_ROLLBACK_COMPLETE", " ".join(p.stdout.split()))


class SkipRuleCase(RecoveryBase):
    LIVE = "WorkerPythonLive"

    def test_i1343_a_live_endpoint_ready_on_the_version_served_before_is_skipped_and_named(self) -> None:
        # the stage's own state: the endpoint reads READY on version 148, the version the stack's last good deploy made (WorkerPythonVersion)
        self.failed_stage(updating=0, failed=[[self.LIVE, "AWS::BedrockAgentCore::RuntimeEndpoint", REASON], [CR, "Custom::AWS", REASON]])
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        (call,) = self.recover_calls()
        self.assertEqual(call[call.index("--resources-to-skip") + 1:], [self.LIVE], "only the endpoint is skipped; the custom resource is rolled back")
        self.assertIn(f"Skipping {self.LIVE}: its endpoint live on {RID} reads READY on version 148, the version the stage served before the failed update, "
                      "so its rollback has nothing left to do", " ".join(p.stdout.split()))

    def test_i1343_no_resource_outside_the_rule_is_skipped(self) -> None:
        cases = {
            "live on another version": dict(live={"liveVersion": "149", "status": "READY"}),
            "live not READY": dict(live={"liveVersion": "148", "status": "UPDATING"}),
            "another resource type": dict(failed=[["WorkerPython", "AWS::BedrockAgentCore::Runtime", REASON], [CR, "Custom::AWS", REASON]]),
        }
        for name, kw in cases.items():
            with self.subTest(case=name):
                self.setUp()
                failed = kw.pop("failed", [[self.LIVE, "AWS::BedrockAgentCore::RuntimeEndpoint", REASON], [CR, "Custom::AWS", REASON]])
                self.failed_stage(updating=0, failed=failed, **kw)
                p = self.run_full(*self.UPDATE)
                self.assertEqual(p.returncode, 0, self.out(p))
                (call,) = self.recover_calls()
                self.assertNotIn("--resources-to-skip", call, name)
                self.assertNotIn("Skipping ", p.stdout)


class RetryTextCase(RecoveryBase):
    """Issue 1343: the failed update says `You run ./setup.sh --update to retry`, and that retry must work on the stage it left (the runtimes stack
    UPDATE_ROLLBACK_FAILED, the settings record at status=deploying with the V2 the update was given): the two texts agree."""

    def failed_v2_update(self) -> str:
        """An update with HAMH_RUNTIME_PLATFORM=V2, whose deploy failed in the runtimes stack and whose rollback failed. Returns what it said."""
        self.set_scenario(nine_stacks=True)
        self.with_registry(REAL_REGISTRY.read_text())
        self.deployed()
        self.commit_more()
        self.set_scenario(build={"final": "FAILED", "result": "fail", "failed_phase": "deploy",
                                 "detail": f"DEPLOY-FAIL stack {STACK}", "leaves": {}})
        p = self.run_full(*self.UPDATE, HAMH_RUNTIME_PLATFORM="V2")
        self.assertEqual(p.returncode, 5, self.out(p))
        said = " ".join((p.stdout + p.stderr).split())
        # what the failed deploy left: the stack, the runtime version still UPDATING and the record of the deploy that never finished
        w = self.open_world()
        st = w.w["stacks"][STACK]
        st["status"] = "UPDATE_ROLLBACK_FAILED"
        st["outputs"].update(WorkerPythonRuntimeId=RID, WorkerPythonVersion="148")
        st["rollback"] = {"failed": [[CR, "Custom::AWS", REASON]], "retry": "complete"}
        rt = w.w["runtimes"][RID]
        rt.update(version_status={"149": {"status": "UPDATING", "looks": 1, "then": "READY"}}, latest="149", live={"liveVersion": "148", "status": "READY"})
        params = w.w.setdefault("params", {})
        params["/hamh/direct/settings"] = params["/hamh/direct/settings"].replace("status=deployed", "status=deploying") + "\nset.HAMH_RUNTIME_PLATFORM=V2"
        w.save()
        self.set_scenario(build={})
        return said

    def test_i1343_the_retry_the_failed_update_names_works_on_the_stage_it_left(self) -> None:
        said = self.failed_v2_update()
        self.assertIn("You run ./setup.sh --update to retry", said)
        dry = self.run_full("--update", "--profile", "work", "--region", "us-east-1", "--dry-run", HAMH_RUNTIME_PLATFORM="V1")
        self.assertEqual(dry.returncode, 0, self.out(dry))
        self.assertNotIn("is not healthy", self.flat(dry))
        builds = self.count_calls("codebuild", "start-build")
        retry = self.run_full(*self.UPDATE, HAMH_RUNTIME_PLATFORM="V1")
        self.assertEqual(retry.returncode, 0, self.out(retry))
        self.assertEqual(len(self.recover_calls()), 1)
        self.assertEqual(self.count_calls("codebuild", "start-build"), builds + 1, "the retry went on to the build")

    def test_i1343_the_recovery_names_the_record_of_the_unfinished_update_and_the_retry_leaves_it_deployed(self) -> None:
        self.failed_v2_update()
        for args in (("--dry-run",), ("--yes",)):
            with self.subTest(args=args):
                p = self.run_full("--update", "--profile", "work", "--region", "us-east-1", *args, HAMH_RUNTIME_PLATFORM="V1")
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertIn("The settings record /hamh/direct/settings is status=deploying with HAMH_RUNTIME_PLATFORM=V2 from the update that did not finish; "
                              "the deploy of this update writes it again, with HAMH_RUNTIME_PLATFORM=V1 and status=deployed when it ends", " ".join(p.stdout.split()))
        rec = self.world()["params"]["/hamh/direct/settings"].splitlines()
        self.assertIn("status=deployed", rec, "the V1 retry does not stay at status=deploying")
        self.assertIn("set.HAMH_RUNTIME_PLATFORM=V1", rec)


class OtherStackCase(RecoveryBase):
    def test_i1343_another_stage_stack_in_update_rollback_failed_keeps_the_refusal(self) -> None:
        self.set_scenario(nine_stacks=True)
        self.deployed()
        w = self.open_world()
        w.w["stacks"]["hamh-direct-control"]["status"] = "UPDATE_ROLLBACK_FAILED"
        w.save()
        before = len(self.mutations())
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("the stage direct exists in account", self.flat(p))
        self.assertIn("but is not healthy: hamh-direct-control UPDATE_ROLLBACK_FAILED", self.flat(p))
        self.assertEqual(self.recover_calls(), [])
        self.assertEqual(len(self.mutations()), before)

    def test_i1343_a_runtimes_stack_without_the_stage_tags_keeps_the_refusal(self) -> None:
        self.failed_stage(updating=0)
        w = self.open_world()
        w.w["stacks"][STACK]["tags"] = {"project": "someone-else"}
        w.save()
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn(f"but is not healthy: {STACK} UPDATE_ROLLBACK_FAILED", self.flat(p))
        self.assertEqual(self.recover_calls(), [])


if __name__ == "__main__":
    unittest.main()
