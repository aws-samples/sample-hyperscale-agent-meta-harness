"""Issue 1343, setup's half: `./setup.sh --update` recovers the stage's own runtimes stack from UPDATE_ROLLBACK_FAILED, then goes on with the update.

On a live stage, CloudFormation could not roll the runtimes stack back while a new runtime version was still UPDATING, and the stack ended in
UPDATE_ROLLBACK_FAILED; the update stopped with the refusal of a stage that is not healthy. These rows run the real `setup.sh` from a stand-in checkout
against the stand-in AWS CLI (setup_fake_aws.py, no AWS call), as the other `test_setup_*` suites do:
- the update waits while a runtime version reads UPDATING (progress lines), runs `continue-update-rollback` once with nothing to skip, waits for
  UPDATE_ROLLBACK_COMPLETE, reads the stage again and goes on to the build;
- still UPDATING past the bound gives one sentence (stack, status, blocking resource, next step) and exit 7, with no `continue-update-rollback`;
- a rollback that fails again gives that sentence and exit 5;
- `--dry-run` (and `--preflight-only`) change nothing and name the recovery;
- a resource is skipped only by the rule of the stage's own state (a `live` endpoint that reads READY on the version its own rollback event sets, issue 1379);
  any other resource is never skipped;
- another stage stack in UPDATE_ROLLBACK_FAILED keeps today's refusal;
- issue 1379: the recovery runs under the update's own deploy lock on both routes, decides from what it reads there, and gives the lock back on every exit.
"""

from __future__ import annotations

import signal
import unittest

import setup_fake_aws
from test_setup_update_scenarios import REAL_REGISTRY, ScenarioBase

STACK = "hamh-direct-runtimes"
RID = setup_fake_aws.RUNTIME_ID
CR = "WorkerPythonMmdsV2A1B2C3D4"
REASON = "Agent version 149 must be in READY status. Current status: UPDATING. (Status Code: 409)"


class RecoveryBase(ScenarioBase):
    LIVE = "WorkerPythonLive"
    # the version the rollback of WorkerPythonLive sets, by default the version the stack served (issue 1379: the ResourceProperties of its rollback event)
    SERVED = object()

    def failed_stage(self, *, updating: int = 2, failed: list | None = None, retry: str = "complete", live: dict | None = None,
                     served: str = "148", sets=SERVED) -> None:
        """A deployed stage of nine stacks whose runtimes stack ended in UPDATE_ROLLBACK_FAILED: version 149 of the worker runtime reads UPDATING for
        `updating` looks, the rows of `failed` are the resources whose rollback failed (logical id, type, reason), `retry` is what continue-update-rollback
        does (`complete` or `fail`), `live` the answer of the live endpoint, and `served` the version the stack's last good deploy output (WorkerPythonVersion).
        Issue 1379: `sets` is the AgentRuntimeVersion in the ResourceProperties of the rollback event of WorkerPythonLive (by default `served`; None: the event
        carries no ResourceProperties)."""
        self.set_scenario(nine_stacks=True)
        self.deployed()
        w = self.open_world()
        st = w.w["stacks"][STACK]
        st["status"] = "UPDATE_ROLLBACK_FAILED"
        st["outputs"].update(WorkerPythonRuntimeId=RID, WorkerPythonVersion=served)
        st["rollback"] = {"failed": failed if failed is not None else [[CR, "Custom::AWS", REASON]], "retry": retry}
        sets = served if sets is self.SERVED else sets
        if sets is not None:
            st["rollback"]["properties"] = {self.LIVE: {"AgentRuntimeId": RID, "AgentRuntimeVersion": sets, "Name": "live"}}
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

    # ---- issue 1379: the deploy lock around the recovery ----------------------------------------------------------------------
    def continue_locks(self) -> list:
        """The value of the deploy lock at each continue-update-rollback call (None: there was none)."""
        return self.world().get("continue_locks", [])

    def lock_now(self):
        return self.world().get("params", {}).get(setup_fake_aws.LOCK_PARAM)

    def lock_creates(self) -> list:
        """The calls that create the deploy lock (put-parameter without --overwrite)."""
        return [c for c in self.normalized_calls() if c[:2] == ["ssm", "put-parameter"] and setup_fake_aws.LOCK_PARAM in c and "--overwrite" not in c]

    def lock_hook(self, **change) -> None:
        """What changes in the account when the update creates its deploy lock (the stand-in's `lock_hook`): after the plan, before anything under the lock."""
        self.set_scenario(lock_hook=change)

    def live_skipped(self) -> bool:
        (call,) = self.recover_calls()
        return "--resources-to-skip" in call

    FAILED_LIVE = [["WorkerPythonLive", "AWS::BedrockAgentCore::RuntimeEndpoint", REASON], [CR, "Custom::AWS", REASON]]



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


class UnderTheLockCase(RecoveryBase):
    """Issue 1379: the recovery runs only under this run's own deploy lock, reads the stack again there, and decides the skips from what it reads then."""

    def test_i1379_the_lock_exists_when_continue_update_rollback_is_called_on_the_runner_route(self) -> None:
        self.failed_stage(updating=0)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        (lock,) = self.continue_locks()
        self.assertIsNotNone(lock, "continue-update-rollback was called while the stage had no deploy lock")
        self.assertIn("route=runner", lock.splitlines())
        self.assert_order(["ssm", "put-parameter"], ["stepfunctions", "list-executions"], ["cloudformation", "continue-update-rollback"],
                          ["cloudformation", "deploy", "--stack-name", "hamh-setup-runner"])

    def test_i1379_the_lock_exists_when_continue_update_rollback_is_called_with_build_on_local(self) -> None:
        self.failed_stage(updating=0)
        self.local_checkout()
        self.ham_on_path()
        p = self.run_local()
        self.assertEqual(p.returncode, 0, self.out(p))
        (lock,) = self.continue_locks()
        self.assertIsNotNone(lock, "continue-update-rollback was called while the stage had no deploy lock")
        self.assertIn("route=local", lock.splitlines())
        self.assertEqual(len(self.log_lines("deploy.log")), 1, "scripts/deploy.sh ran once, after the recovery")
        self.assertIsNone(self.lock_now(), "the local route gives the lock back when the deploy has ended")

    def test_i1379_a_live_endpoint_that_changed_after_the_plan_is_decided_under_the_lock(self) -> None:
        cases = {
            # the plan reads live READY on the version the rollback sets (forecast: skip); before the lock someone moves it, so under the lock nothing is skipped
            "skipped in the plan, rolled back under the lock": (dict(live={"liveVersion": "148", "status": "READY"}),
                                                                 {"liveVersion": "149", "status": "READY"}, True, False),
            # the plan reads live UPDATING (forecast: no skip); before the lock it settles READY on that version, so under the lock it is skipped
            "rolled back in the plan, skipped under the lock": (dict(live={"liveVersion": "148", "status": "UPDATING"}),
                                                                {"liveVersion": "148", "status": "READY"}, False, True),
        }
        for name, (seed, then, planned, skipped) in cases.items():
            with self.subTest(case=name):
                self.setUp()
                self.failed_stage(updating=0, failed=self.FAILED_LIVE, **seed)
                self.lock_hook(runtimes={RID: {"live": then}})
                p = self.run_full(*self.UPDATE)
                self.assertEqual(p.returncode, 0, self.out(p))
                plan = " ".join(p.stdout.split())
                self.assertIn("run continue-update-rollback once (skipping WorkerPythonLive)" if planned else
                              "run continue-update-rollback once (no resource skipped)", plan, "the plan's forecast is the preflight's reading")
                self.assertEqual(self.live_skipped(), skipped, name)
                self.assertEqual(f"Skipping {self.LIVE}:" in plan, skipped)

    def test_i1379_a_stack_that_recovered_before_the_lock_gets_no_call_and_the_update_goes_on(self) -> None:
        self.failed_stage(updating=0)
        self.lock_hook(stacks={STACK: {"status": "UPDATE_ROLLBACK_COMPLETE", "rollback": None}})
        builds = self.count_calls("codebuild", "start-build")
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.recover_calls(), [], "no continue-update-rollback for a stack that reads UPDATE_ROLLBACK_COMPLETE under the lock")
        self.assertEqual(self.count_calls("codebuild", "start-build"), builds + 1, "the update went on to the build")
        self.assertIn(f"the stack {STACK} is UPDATE_ROLLBACK_COMPLETE already", " ".join(p.stdout.split()))

    def test_i1379_pass_2_moved_live_and_the_rollback_failed_nothing_is_skipped(self) -> None:
        # pass 2 pinned live to the version it made (the stack's output WorkerPythonVersion is 150, live reads READY on 150); its update failed after that and
        # the endpoint's own rollback, back to 148, failed too: rolling it back is still to do
        self.failed_stage(updating=0, failed=self.FAILED_LIVE, served="150", sets="148", live={"liveVersion": "150", "status": "READY"})
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertFalse(self.live_skipped(), "live on the version pass 2 made is not the version the rollback sets")
        self.assertNotIn("Skipping ", p.stdout)

    def test_i1379_a_rollback_event_without_the_version_skips_nothing(self) -> None:
        # live reads READY on the stack's output version, but the rollback event of WorkerPythonLive names no version: nothing says what the rollback sets
        self.failed_stage(updating=0, failed=self.FAILED_LIVE, sets=None)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertFalse(self.live_skipped())
        self.assertNotIn("Skipping ", p.stdout)

    def test_i1379_the_version_of_another_resources_rollback_event_is_no_input(self) -> None:
        # the custom resource's event (newer, listed first) names version 148, live reads READY on 148, and the endpoint's own event names 147: the endpoint's
        # rollback is still to do
        self.failed_stage(updating=0, failed=[[CR, "Custom::AWS", REASON], [self.LIVE, "AWS::BedrockAgentCore::RuntimeEndpoint", REASON]], sets="147")
        w = self.open_world()
        w.w["stacks"][STACK]["rollback"]["properties"][CR] = {"AgentRuntimeVersion": "148"}
        w.save()
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertFalse(self.live_skipped(), "only the endpoint's own rollback event names the version its rollback sets")

    def test_i1379_exit_7_of_the_recovery_gives_the_lock_back(self) -> None:
        self.failed_stage(updating=1000)
        creates = len(self.lock_creates())
        p = self.run_full(*self.UPDATE, HAMH_SETUP_STACK_LOOKS="3")
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertEqual(len(self.lock_creates()), creates + 1, "the wait ran under the update's own lock")
        self.assertIsNone(self.lock_now(), "the lock is given back")
        self.assertIn("The deploy lock of the stage is released.", self.flat(p))
        self.assertEqual(self.recover_calls(), [])
        self.assertEqual(self.receipt()["state"], "failed", "the end of the recovery is the end of a failed update (full_rt_stop)")

    def test_i1379_exit_5_of_the_recovery_gives_the_lock_back(self) -> None:
        self.failed_stage(updating=0, retry="fail")
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 5, self.out(p))
        (lock,) = self.continue_locks()
        self.assertIsNotNone(lock, "continue-update-rollback was called while the stage had no deploy lock")
        self.assertIsNone(self.lock_now(), "the lock is given back")
        self.assertIn("The deploy lock of the stage is released.", self.flat(p))
        self.assertEqual(self.receipt()["state"], "failed", "the end of the recovery is the end of a failed update (full_rt_stop)")

    def test_i1379_the_lock_is_written_again_while_the_recovery_waits(self) -> None:
        self.failed_stage(updating=3)
        start = len(self.normalized_calls())
        p = self.run_full(*self.UPDATE, HAMH_SETUP_LOCK_REFRESH_SECONDS="0")
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.normalized_calls()[start:]
        lock = setup_fake_aws.LOCK_PARAM
        made = [i for i, c in enumerate(calls) if c[:2] == ["ssm", "put-parameter"] and lock in c and "--overwrite" not in c]
        call = [i for i, c in enumerate(calls) if c[:2] == ["cloudformation", "continue-update-rollback"]]
        self.assertTrue(made and call and made[0] < call[0], "the lock was created before the recovery")
        waits = [i for i in range(made[0], call[0]) if calls[i][:2] == ["bedrock-agentcore-control", "get-agent-runtime"]]
        self.assertTrue(waits, "the recovery waited under the lock")
        renewals = [i for i in range(waits[0], call[0]) if calls[i][:2] == ["ssm", "put-parameter"] and lock in calls[i] and "--overwrite" in calls[i]]
        self.assertGreaterEqual(len(renewals), 2, "the lock is written again while the recovery waits")

    def test_i1379_a_run_that_attaches_to_a_running_build_does_not_recover(self) -> None:
        # the run that started the build holds the deploy lock; a run of the same commit that attaches to that build takes no lock of its own, so it recovers nothing
        self.failed_stage(updating=0)
        self.set_scenario(connection_lost=True)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 6, self.out(p))
        self.assertEqual(len(self.recover_calls()), 1, "the run that took the lock recovered the stack")
        # the stack reads UPDATE_ROLLBACK_FAILED again while that build runs
        w = self.open_world()
        w.w["stacks"][STACK].update(status="UPDATE_ROLLBACK_FAILED", rollback={"failed": [[CR, "Custom::AWS", REASON]], "retry": "complete"})
        w.save()
        self.set_scenario(connection_lost=False)
        creates = len(self.lock_creates())
        q = self.run_full(*self.UPDATE)
        self.assertIn("Attaching to the running build", q.stdout, "TRIGGER PRESENT: this run attached to the build of the lock")
        self.assertEqual(len(self.recover_calls()), 1, "a run that attaches to another setup's build does not recover")
        self.assertNotIn("The update would first recover", " ".join(q.stdout.split()))
        self.assertNotIn("Recovering the stack", q.stdout, "no recovery step on the attach route")
        self.assertEqual(len(self.lock_creates()), creates, "the attached run takes no lock of its own")


    def test_i1379_ctrl_c_after_continue_update_rollback_does_not_say_the_stage_is_unchanged(self) -> None:
        # the recovery runs under the lock's own Ctrl-C handler (rn_lock_interrupted); once continue-update-rollback was called the stack is changing
        self.failed_stage(updating=0)
        w = self.open_world()
        w.w["stacks"][STACK]["rollback"]["looks"] = 50
        w.save()
        held = self.held_program("sleep")
        proc = self.popen(*self.UPDATE, HAMH_SETUP_POLL_SECONDS="1")
        proc.wait_ready(lambda: len(self.recover_calls()) == 1, 120.0, "setup.sh to call continue-update-rollback")
        self.hold_in_the_pause(proc, held, at="the stack it continued")
        self.assertEqual(len(self.recover_calls()), 1, "TRIGGER PRESENT: continue-update-rollback was called")
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, 6, done.output)
        self.assertNotIn("The stage is unchanged", flat)
        self.assertIn(f"The stack {STACK} was given continue-update-rollback and may still be rolling back", flat)
        self.assertIsNone(self.lock_now(), "the lock is given back")


class ReviewFixCase(RecoveryBase):
    """The review of issue 1379: what a Ctrl-C says at each moment of the recovery, the words of an end of the lock while the recovery waits, and the line of an
    endpoint that cannot be read for the skip rule."""

    RUNNER_STACK = "hamh-setup-runner"
    TAKEN = "another setup took it while this run recovered the stack " + STACK

    def held(self, proc, hold, at: str) -> None:
        """Waits until setup is held: in the pause between two looks (`hold` is what held_program("sleep") returned) or in one call of the AWS CLI (what
        held_call returned). A signal of these tests is sent only after this."""
        if isinstance(hold, tuple):
            self.hold_in_the_pause(proc, hold, at)
            return
        hold.armed.touch()
        proc.wait_ready(hold.waiting.exists, 120.0, f"setup.sh to make the call that the test holds ({at})")

    def test_d1379fix_ctrl_c_while_continue_update_rollback_is_under_way_says_the_call_may_have_reached_cloudformation(self) -> None:
        self.failed_stage(updating=0)
        call = self.held_call("continue-update-rollback", at="taken", until="signal")
        proc = self.popen(*self.UPDATE)
        self.held(proc, call, "the call continue-update-rollback")
        self.assertEqual(len(self.recover_calls()), 1, "TRIGGER PRESENT: the account took the call")
        self.assertEqual(self.status(), "UPDATE_ROLLBACK_IN_PROGRESS", "TRIGGER PRESENT: and the stack is rolling back")
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, 6, done.output)
        self.assertNotIn("The stage is unchanged", flat)
        self.assertIn(f"This run was sending continue-update-rollback for the stack {STACK} when it was stopped: the call may have reached CloudFormation, "
                      "so the stack may be rolling back", flat)
        self.assertIsNone(self.lock_now(), "the lock is given back")

    def test_d1379fix_ctrl_c_after_the_rollback_has_ended_says_the_stack_was_rolled_back(self) -> None:
        self.failed_stage(updating=0)
        call = self.held_call("cloudformation", "deploy", self.RUNNER_STACK, until="signal")
        proc = self.popen(*self.UPDATE)
        self.held(proc, call, "the install of the runner after the recovery")
        self.assertEqual(len(self.recover_calls()), 1, "TRIGGER PRESENT: the recovery called continue-update-rollback")
        self.assertEqual(self.status(), "UPDATE_ROLLBACK_COMPLETE", "TRIGGER PRESENT: and the rollback has ended")
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, 6, done.output)
        self.assertNotIn("may still be rolling back", flat)
        self.assertNotIn("The stage is unchanged", flat)
        self.assertIn(f"This run's continue-update-rollback rolled the stack {STACK} back: it reads UPDATE_ROLLBACK_COMPLETE "
                      "and holds the stage as it was before the failed update", flat)
        self.assertIsNone(self.lock_now(), "the lock is given back")

    def test_d1379fix_a_lock_another_setup_took_while_the_recovery_waits_names_the_recovery(self) -> None:
        self.failed_stage(updating=3)
        lock = setup_fake_aws.LOCK_PARAM
        # once this run has created its lock, the first look at a runtime (the recovery's, under the lock) finds another text in the lock's place
        self.set_scenario(on_call=[{"match": "get-agent-runtime --agent-runtime-id", "armed_by": f"ssm put-parameter --name {lock}", "params": {lock: {}}}])
        p = self.run_full(*self.UPDATE, HAMH_SETUP_LOCK_REFRESH_SECONDS="0")
        flat = self.flat(p)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn(self.TAKEN, flat)
        self.assertNotIn("while this run looked for active runs", flat)
        self.assertEqual(self.recover_calls(), [])
        self.assertEqual(self.lock_now(), "x", "the other setup's lock is left alone")

    def test_d1379fix_a_lock_removed_while_the_recovery_waits_names_the_recovery(self) -> None:
        self.failed_stage(updating=3)
        lock = setup_fake_aws.LOCK_PARAM
        # once this run has created its lock, the first look at a runtime (the recovery's, under the lock) finds the lock deleted by someone else
        self.set_scenario(on_call=[{"match": "get-agent-runtime --agent-runtime-id", "armed_by": f"ssm put-parameter --name {lock}", "params_gone": [lock]}])
        p = self.run_full(*self.UPDATE, HAMH_SETUP_LOCK_REFRESH_SECONDS="0")
        flat = self.flat(p)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn(f"the deploy lock {lock} of this run was removed by someone else while it recovered the stack {STACK}", flat)
        self.assertNotIn("while it looked for active runs", flat)
        self.assertEqual(self.recover_calls(), [])
        self.assertIsNone(self.lock_now(), "no lock was written in its place")

    def test_d1379fix_a_lock_not_written_for_the_limit_while_the_recovery_waits_names_the_recovery(self) -> None:
        self.failed_stage(updating=60)
        # the stand-in checkout carries the number file with 8 seconds in the place of the 30 minutes of a lock nobody renews
        crate = self.repo / "crates" / "control-api"
        crate.mkdir(parents=True, exist_ok=True)
        (crate / "deploy-lock-stale-seconds.txt").write_text("8\n")
        self.commit_more()
        p = self.run_full(*self.UPDATE, HAMH_SETUP_POLL_SECONDS="1")
        flat = self.flat(p)
        self.assertEqual(p.returncode, 6, self.out(p))
        self.assertIn(f"the deploy lock {setup_fake_aws.LOCK_PARAM} of stage direct was not written for more than 0 minutes while this run recovered the stack {STACK}",
                      flat)
        self.assertNotIn("while this run looked for active runs", flat)
        self.assertEqual(self.recover_calls(), [])
        self.assertIsNone(self.lock_now(), "the lock is given back")

    def test_d1379fix_an_endpoint_that_cannot_be_read_is_said_and_rolled_back(self) -> None:
        self.failed_stage(updating=0, failed=self.FAILED_LIVE)
        denied = "An error occurred (AccessDeniedException) when calling the GetAgentRuntimeEndpoint operation: not allowed"
        self.set_scenario(faults=[{"match": "get-agent-runtime-endpoint", "exit": 254, "stderr": denied}])
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertFalse(self.live_skipped(), "an endpoint that cannot be read is rolled back")
        self.assertIn(f"warn  could not read the endpoint live of the runtime {RID} ({denied}); {self.LIVE} is rolled back, not skipped", p.stdout)
        self.assertIn(f"could not read the endpoint live of the runtime {RID}: {denied}", self.run_log(), "the run's log keeps the error")

    def test_i1379_the_plan_says_an_unread_endpoint_would_be_rolled_back(self) -> None:
        # The plan step rolls nothing back: a failed read of the endpoint there is a forecast of what the recovery would do.
        self.failed_stage(updating=0, failed=self.FAILED_LIVE)
        denied = "An error occurred (AccessDeniedException) when calling the GetAgentRuntimeEndpoint operation: not allowed"
        self.set_scenario(faults=[{"match": "get-agent-runtime-endpoint", "exit": 254, "stderr": denied}])
        for extra in ("--dry-run", "--preflight-only"):
            with self.subTest(extra=extra):
                p = self.run_full("--update", "--profile", "work", "--region", "us-east-1", extra)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertEqual(self.recover_calls(), [])
                self.assertIn(f"warn  could not read the endpoint live of the runtime {RID} ({denied}); {self.LIVE} would be rolled back, "
                              "not skipped", p.stdout)
                self.assertNotIn("is rolled back, not skipped", p.stdout)

    def test_d1379fix_a_rollback_event_without_the_version_reads_no_endpoint(self) -> None:
        # nothing to compare with, so the endpoint is not read and no warning about a read is said, even where that read would fail
        self.failed_stage(updating=0, failed=self.FAILED_LIVE, sets=None)
        self.set_scenario(faults=[{"match": "get-agent-runtime-endpoint", "exit": 254, "stderr": "An error occurred (AccessDeniedException): not allowed"}])
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertFalse(self.live_skipped())
        self.assertEqual(self.count_calls("bedrock-agentcore-control", "get-agent-runtime-endpoint"), 0)
        self.assertNotIn("could not read the endpoint live", p.stdout)

    def run_log(self) -> str:
        """The log of this machine's newest run."""
        logs = sorted((self.receipt_path().parent / "logs").glob("setup-*.log"))
        return logs[-1].read_text(encoding="utf-8") if logs else ""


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
