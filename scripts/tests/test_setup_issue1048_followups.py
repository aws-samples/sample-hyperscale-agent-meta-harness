#!/usr/bin/env python3
"""Issue 1048: setup's follow-ups after the leftover fixes, driven without a terminal against the stand-in AWS CLI.

- `RolledBackTeardownCase` (the bug): `./setup.sh --teardown` kept setup's own runner stack whose first create rolled back (ROLLBACK_COMPLETE, setup's
  two tags project=... and managed-by=setup.sh, no live resource), while a full setup on a deployed stage deletes it. Teardown now deletes that
  stack by its exact name. It reads the count of the stack's live resources (the rows that are not DELETE_COMPLETE) before its plan and once more
  right before the delete call; a stack that lists a live resource, whose resources cannot be read, or that lacks one of the two tags is kept and
  named. `RolledBackHelperCase` plays the reads the stand-in account does not give.
- `NotDeployedWayCase`: on a stage that is not deployed, the standing sentence of a runner stack without a bucket no longer says that a teardown
  removes the stage and the runner; it says what a teardown does with that stack.
- `UnsafeWordCase`: a receipt word `stack <runner> and bucket <text>` whose text is no safe name (only a hand-edited receipt holds one) is cleared
  when a run begins, as every word was before: no later step of the run can judge it.
- `StaysForAnotherSetupCase`: a runner that stays because another setup uses it (its build runs, or another setup holds the deploy lock) leaves
  the receipt's word, and status goes on naming it.
- `OtherNamePlanCase`: the plan's note for a stack in REVIEW_IN_PROGRESS whose name is none of the nine names of the stage's stacks promises no
  deploy. `PreviousNameRunnerCase`: status and doctor name a runner stack of the previous names that an interrupted deploy left (REVIEW_IN_PROGRESS,
  no tag), which a teardown removes.

No real account is called.
"""

from __future__ import annotations

import unittest

import setup_fake_aws
import test_setup_b1010_stage_stack_in_review as b1010
import test_setup_b1018_runner_stack_no_bucket as b1018
import test_setup_b1019_receipt_retained as b1019
import test_setup_b1020_runner_stack_left_teardown as b1020
from test_setup_full_units import HelperCase
from test_setup_update_guard import UpdateBase
from test_setup_update_runner import RunnerUpdateBase, fake_now

RUNNER = "hamh-setup-runner"
OLD_RUNNER = setup_fake_aws.leg(RUNNER)
PROJECT = setup_fake_aws.PROJECT_TAGS["project"]
PAIR = {"project": PROJECT, "managed-by": "setup.sh"}
RBC = "ROLLBACK_COMPLETE"
# what CloudFormation lists for a stack whose first create rolled back: the resources it made, each DELETE_COMPLETE
GONE_ROWS = [{"logical": "SetupBucket", "type": "AWS::S3::Bucket", "id": "hamh-setup-gone", "status": "DELETE_COMPLETE"},
             {"logical": "RunnerRole", "type": "AWS::IAM::Role", "id": "hamh-setup-runner-role", "status": "DELETE_COMPLETE"}]
LIVE_ROW = [{"logical": "LeftRole", "type": "AWS::IAM::Role", "id": "left-role", "status": "DELETE_SKIPPED"}]
LIVE_QUERY = "length(StackResourceSummaries[?ResourceStatus!='DELETE_COMPLETE'])"
PLAN = ("stack {name} (ROLLBACK_COMPLETE: its first create failed and CloudFormation removed what that create had made; it carries setup's two tags "
        "and holds no live resource; it is no runner and has no bucket, and it is deleted first)")
WOULD = "would delete the stack {name}, which holds no live resource (its first create rolled back; it has no bucket)"
DELETING = "Deleting stack {name} (ROLLBACK_COMPLETE: it carries setup's two tags and holds no live resource) ..."
DELETED = "ok stack {name} deleted"
CONSOLE = f"look at the stack in the CloudFormation console (account {setup_fake_aws.ACCOUNT}, Region us-east-1)"


def live_read(name: str = RUNNER) -> list:
    """The read of the count of a stack's live resources."""
    return ["cloudformation", "list-stack-resources", "--stack-name", name, "--query", LIVE_QUERY, "--output", "text"]


def delete_call(name: str = RUNNER) -> list:
    return ["cloudformation", "delete-stack", "--stack-name", name]


class RolledBackBase(b1020.RunnerBase):
    def rolled(self, name: str = RUNNER, tags=None, resources=None) -> None:
        self.left(name, status=RBC, tags=dict(PAIR if tags is None else tags), resources=list(GONE_ROWS if resources is None else resources))

    def live_reads(self) -> list:
        return [c for c in self.later("cloudformation", "list-stack-resources") if LIVE_QUERY in c]


class RolledBackTeardownCase(RolledBackBase):
    """The bug: a teardown deletes setup's own runner stack whose first create rolled back."""

    def test_issue1048_teardown_deletes_setups_rolled_back_runner_stack_by_its_exact_name(self) -> None:
        self.rolled()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(PLAN.format(name=RUNNER), said)
        self.assertEqual(self.deletes(), [delete_call()], "one delete call, for setup's own stack by its exact name")
        self.assertIsNone(self.state_of(RUNNER), "the stack is gone")
        self.assertIn(DELETING.format(name=RUNNER), said)
        self.assertIn(DELETED.format(name=RUNNER), said)
        self.assertNotIn(f"kept: stack {RUNNER}", said)
        self.assertEqual(self.bucket_calls(), [], "the stack has no bucket, so none is emptied")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")

    def test_issue1048_the_count_is_read_right_before_the_delete(self) -> None:
        self.rolled()
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.normalized_calls()[self.mark:]
        at = calls.index(delete_call())
        self.assertEqual(calls[at - 1], live_read(), "the call right before the delete reads the count of the live resources")
        self.assertEqual(self.live_reads(), [live_read(), live_read()], "read before the plan and once more right before the delete")

    def test_issue1048_beside_a_deployed_stage_it_goes_at_the_place_of_the_runner(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        self.rolled()
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        deleted = [c[c.index("--stack-name") + 1] for c in self.deletes()]
        self.assertEqual(deleted, [RUNNER, "hamh-direct-control", "hamh-direct-data", "hamh-direct-network"], "each stack once, the runner stack first")

    def test_issue1048_a_dry_run_names_it_and_deletes_nothing(self) -> None:
        self.rolled()
        p = self.run_full(*self.DRY)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(PLAN.format(name=RUNNER), said)
        self.assertIn(WOULD.format(name=RUNNER), said)
        self.assertEqual(self.deletes(), [])
        self.assertEqual(self.changes(), [], "a dry run changes nothing")
        self.assertEqual(self.state_of(RUNNER), RBC)

    def test_issue1048_under_the_previous_names_the_same(self) -> None:
        self.rolled(OLD_RUNNER, tags={"project": setup_fake_aws.LEGACY_PROJECT, "managed-by": "setup.sh"})
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.deletes(), [delete_call(OLD_RUNNER)])
        self.assertIsNone(self.state_of(OLD_RUNNER))

    def test_issue1048_without_both_tags_the_stack_is_kept(self) -> None:
        for tags in ({}, {"project": PROJECT}, {"managed-by": "setup.sh"}, {"project": "another-project", "managed-by": "setup.sh"}):
            with self.subTest(tags=tags):
                self.rolled(tags=tags)
                p = self.run_full(*self.TEAR)
                said = self.flat_all(p)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertEqual(self.deletes(), [], "no delete call")
                self.assertEqual(self.state_of(RUNNER), RBC)
                self.assertIn(f"kept: stack {RUNNER} was not touched (it is {RBC};", said)

    def test_issue1048_a_live_resource_keeps_the_stack_and_names_it(self) -> None:
        self.rolled(resources=GONE_ROWS + LIVE_ROW)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(self.deletes(), [], "a stack that lists a live resource is not deleted")
        self.assertEqual(self.state_of(RUNNER), RBC)
        self.assertNotIn(PLAN.format(name=RUNNER), said)
        self.assertIn(f"kept: stack {RUNNER} was not touched (it is {RBC} and carries setup's two tags, and it lists 1 resource(s) that are not "
                      f"deleted; {CONSOLE})", said)
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_issue1048_a_count_that_cannot_be_read_keeps_the_stack(self) -> None:
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {RUNNER} --query {LIVE_QUERY}", "exit": 254, "stderr": b1020.DENIED}])
        self.rolled()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(self.deletes(), [])
        self.assertEqual(self.state_of(RUNNER), RBC)
        self.assertIn(f"could not read what the runner stack {RUNNER} holds: {b1020.DENIED}", said, "the read that failed is named")
        self.assertNotIn(PLAN.format(name=RUNNER), said)
        self.assertEqual(p.returncode, 8, "a read that failed is no clean result\n" + self.out(p))

    def test_issue1048_beside_a_deployed_stage_a_live_resource_is_kept_and_not_called_late(self) -> None:
        # the plan saw the stack and kept it; the delete pass must not take it for a stack that appeared after the plan
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        self.rolled(resources=GONE_ROWS + LIVE_ROW)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertNotIn("appears after plan confirmation", said, "the plan saw this stack and kept it")
        self.assertIn(f"kept: stack {RUNNER} was not touched (it is {RBC} and carries setup's two tags, and it lists 1 resource(s) that are not "
                      f"deleted; {CONSOLE})", said)
        self.assertEqual([c for c in self.deletes() if RUNNER in c], [], "no delete call for the stack the plan kept")
        self.assertEqual(self.state_of(RUNNER), RBC)
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_issue1048_beside_a_deployed_stage_a_count_that_cannot_be_read_is_not_called_late(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True,
                          faults=[{"match": f"list-stack-resources --stack-name {RUNNER} --query {LIVE_QUERY}", "exit": 254, "stderr": b1020.DENIED}])
        self.rolled()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertNotIn("appears after plan confirmation", said, "the plan saw this stack and kept it")
        self.assertIn(f"could not read what the runner stack {RUNNER} holds: {b1020.DENIED}", said, "the read that failed is named")
        self.assertEqual([c for c in self.deletes() if RUNNER in c], [], "no delete call for the stack the plan kept")
        self.assertEqual(self.state_of(RUNNER), RBC)
        self.assertEqual(p.returncode, 8, "a read that failed is no clean result\n" + self.out(p))

    def test_issue1048_a_live_resource_by_the_delete_keeps_the_stack(self) -> None:
        # the plan saw the stack empty; by the delete pass it lists a live resource: no delete call, the result names it as left
        self.set_scenario(on_call=[{"match": b1020.DELETE_PASS_READ, "armed_by": "deploy-lock", "stack_left": RUNNER, "status": RBC, "tags": dict(PAIR),
                                    "resources": GONE_ROWS + LIVE_ROW}])
        self.rolled()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(PLAN.format(name=RUNNER), said, "TRIGGER PRESENT: the plan named the stack for deletion")
        self.assertEqual(self.deletes(), [], "no delete call")
        self.assertEqual(self.state_of(RUNNER), RBC)
        self.assertIn(f"LEFT: stack {RUNNER} is still there ({RBC}): it lists 1 resource(s) that are not deleted now, so it was not deleted", said)
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_issue1048_a_refused_delete_is_named_as_left(self) -> None:
        refused = "An error occurred (ValidationError) when calling the DeleteStack operation: refused"
        self.set_scenario(faults=[{"match": f"delete-stack --stack-name {RUNNER}", "exit": 254, "stderr": refused}])
        self.rolled()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assertIn(f"FAILED: could not delete the stack {RUNNER}: {refused}", said)
        self.assertIn(f"LEFT: stack {RUNNER} is still there ({RBC}): the delete was refused: {refused}", said)
        self.assertEqual(self.state_of(RUNNER), RBC)

    def test_issue1048_a_stack_that_appears_after_the_plan_is_not_touched(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True,
                          on_call=[{"match": b1020.DELETE_PASS_READ, "armed_by": "deploy-lock", "stack_left": RUNNER, "status": RBC, "tags": dict(PAIR)}])
        self.mark = len(self.calls())
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual([c for c in self.deletes() if RUNNER in c], [], "the confirmed plan is the limit")
        self.assertIn(f"The stack {RUNNER} appears after plan confirmation and is not touched.", said)

    def test_issue1048_a_setup_that_holds_the_lock_stops_the_teardown(self) -> None:
        self.rolled()
        self.seed_lock(token="ab" * 16, holder="laptop-2:77", identity="x", route="runner", started=fake_now(60), commit="c" * 40, inputs="0" * 64)
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertEqual(self.deletes(), [], "nothing is deleted under a running setup")
        self.assertEqual(self.state_of(RUNNER), RBC)


ROLLED_SNIPPET = r"""
say() { printf '%s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*" >&2
  AWS_ERR=""
  case "$*" in
    *"--query Stacks[0].StackStatus"*) AWS_OUT=$STATE ;;
    *"list-stack-resources"*)
      if [ -n "$COUNTFAIL" ]; then AWS_OUT=""; AWS_ERR=$COUNTFAIL; return 254; fi
      AWS_OUT=$COUNT ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
ACCOUNT=210987654321
REGION=us-east-1
STAGE=direct
HAMH_SETUP_RETRY_SECONDS=0
td_use_generation current
td_runner_no_runner "$TAGS"
printf 'other=%s bare=%s rolled=%s state=%s\n' "$TD_RUNNER_OTHER" "$TD_RUNNER_BARE" "${TD_RUNNER_ROLLED:-unset}" "$TD_RUNNER_STATE"
"""


class RolledBackHelperCase(HelperCase):
    """`td_runner_no_runner` with a stand-in for setup's call function: every answer of the count read and every form of the tags."""

    FILES = b1020.RunnerReadCase.FILES
    OWN = "project\thyperscale-agent-meta-harness\nmanaged-by\tsetup.sh"

    def read(self, state: str = RBC, tags: str = OWN, count: str = "0", countfail: str = "") -> str:
        p = self.sh(ROLLED_SNIPPET, *self.FILES, STATE=state, TAGS=tags, COUNT=count, COUNTFAIL=countfail)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        return p.stdout.splitlines()[-1]

    def test_issue1048_only_the_whole_answer_0_with_both_tags_takes_the_stack(self) -> None:
        self.assertEqual(self.read(), f"other=0 bare=0 rolled=1 state={RBC}")
        for count in ("1", "2", "", "None", "0\n0", "00", "x"):
            with self.subTest(count=count):
                self.assertEqual(self.read(count=count), f"other=1 bare=0 rolled=0 state={RBC}")
        self.assertEqual(self.read(countfail="denied"), f"other=1 bare=0 rolled=0 state={RBC}")
        for tags in ("", "project\thyperscale-agent-meta-harness", "managed-by\tsetup.sh", "project\tother\nmanaged-by\tsetup.sh",
                     "project\thyperscale-agent-meta-harness\nmanaged-by\tsomething-else"):
            with self.subTest(tags=tags):
                self.assertEqual(self.read(tags=tags), f"other=1 bare=0 rolled=0 state={RBC}")

    def delete_pass(self, rolled: str, kept: str) -> tuple:
        """`td_runner_no_runner` in the delete pass (TD_PLAN_CUT=1) after a plan that froze the slots plan-runner-rolled and plan-runner-rolled-kept."""
        body = ROLLED_SNIPPET.replace("td_runner_no_runner \"$TAGS\"\n", "td_slot_set plan-runner-rolled \"$ROLLED\"\ntd_slot_set plan-runner-rolled-kept \"$KEPT\"\n"
                                      "TD_PLAN_CUT=1\ntd_runner_no_runner \"$TAGS\"\nprintf 'why=%s\\n' \"$TD_RUNNER_ROLLED_WHY\"\n")
        p = self.sh(body, *self.FILES, STATE=RBC, TAGS=self.OWN, COUNT="0", COUNTFAIL="", ROLLED=rolled, KEPT=kept)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertNotIn("list-stack-resources", p.stderr, "the delete pass does not read the count here")
        return tuple(p.stdout.splitlines()[-2:])

    def test_issue1048_the_delete_pass_keeps_a_stack_the_plan_kept_with_its_reason(self) -> None:
        # the plan kept the stack (a count above 0, or one it could not read): the delete pass keeps it with the plan's reason, not as a late stack
        for kept in ("it lists 1 resource(s) that are not deleted", "what it holds could not be read"):
            with self.subTest(kept=kept):
                self.assertEqual(self.delete_pass("0", kept), (f"why={kept}", f"other=1 bare=0 rolled=0 state={RBC}"))

    def test_issue1048_the_delete_pass_takes_a_stack_the_plan_named_or_did_not_see(self) -> None:
        # named by the plan (rolled=1) it goes on to the delete; not seen by the plan (no reason) it is the late stack that run_teardown warns about
        for rolled in ("1", "0"):
            with self.subTest(rolled=rolled):
                self.assertEqual(self.delete_pass(rolled, ""), ("why=", f"other=0 bare=0 rolled=1 state={RBC}"))

    def test_issue1048_no_other_state_is_taken(self) -> None:
        for state in ("CREATE_FAILED", "DELETE_FAILED", "ROLLBACK_FAILED", "CREATE_COMPLETE", "UPDATE_ROLLBACK_COMPLETE", "ROLLBACK_IN_PROGRESS"):
            with self.subTest(state=state):
                self.assertEqual(self.read(state=state), f"other=1 bare=0 rolled=0 state={state}")


class NotDeployedWayCase(HelperCase):
    """the standing sentence on a stage that is not deployed, for a runner stack that names no bucket."""

    def way(self, state: str, stage: str, bucket: str = "") -> str:
        p = self.sh(b1018.WAY_SNIPPET, "lib", "runner", HOW="standing", STATE=state, KNOWN=state, BUCKET=bucket, STAGE=stage, LOOKFAIL="",
                    OWN_ACCOUNT="210987654321", OWN_REGION="us-east-1")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        return next(c[len("WORDS "):] for c in p.stdout.splitlines() if c.startswith("WORDS "))

    def test_issue1048_a_stack_without_a_bucket_is_not_said_to_be_removed_by_a_teardown(self) -> None:
        for stage in ("none", "partial", ""):
            for state in ("CREATE_FAILED", "DELETE_FAILED", "CREATE_COMPLETE", RBC, ""):
                with self.subTest(stage=stage, state=state):
                    words = self.way(state, stage)
                    self.assertNotIn("remove the stage and the runner", words)
                    self.assertNotIn("removes the stage and the runner", words)
                    self.assertIn("Run ./setup.sh --full to finish the setup.", words)
                    self.assertIn("./setup.sh --teardown removes what exists of the stage", words)

    def test_issue1048_the_teardown_sentence_follows_the_state(self) -> None:
        self.assertTrue(self.way("CREATE_FAILED", "none").endswith("./setup.sh --teardown removes what exists of the stage and leaves this stack."))
        self.assertTrue(self.way(RBC, "none").endswith(
            "./setup.sh --teardown removes what exists of the stage, and it deletes this stack when the stack carries the two tags that setup writes "
            "(project=hyperscale-agent-meta-harness and managed-by=setup.sh) and holds no live resource; otherwise it leaves this stack."))
        self.assertTrue(self.way("", "none").endswith("./setup.sh --teardown removes what exists of the stage and says what it does with this stack."))

    def test_issue1048_a_runner_with_its_bucket_keeps_its_way_out(self) -> None:
        # regression: passes before the change
        for stage in ("none", "partial"):
            with self.subTest(stage=stage):
                self.assertTrue(self.way("CREATE_COMPLETE", stage, bucket="hamh-setup-210987654321-us-east-1").endswith(b1018.NOT_DEPLOYED_WAY))


BUILD_FAILS = {"final": "FAILED", "result": "fail", "failed_phase": "deploy", "detail": "DEPLOY-FAIL stack hamh-direct-network"}


class UnsafeWordCase(b1019.WordMixin, UpdateBase):
    """a word whose bucket text is no safe name is cleared when the run begins."""

    def failed_update(self, word: str):
        self.deployed()
        self.commit_more()
        self.write_word(word)
        self.set_scenario(build=dict(BUILD_FAILS))
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 5, "TRIGGER PRESENT: the run passed its confirmation and failed later\n" + self.out(p))
        return p

    def test_issue1048_a_word_whose_bucket_is_no_safe_name_is_cleared_at_the_begin(self) -> None:
        self.failed_update(f"stack {RUNNER} and bucket a bucket;with spaces")
        self.assertEqual(self.receipt().get("retained", ""), "", "no later step can judge such a word, so it goes at the begin")

    def test_issue1048_a_word_with_an_empty_bucket_text_is_cleared_at_the_begin(self) -> None:
        self.failed_update(f"stack {RUNNER} and bucket ")
        self.assertEqual(self.receipt().get("retained", ""), "")

    def test_issue1048_a_word_with_a_safe_bucket_name_stays_as_before(self) -> None:
        # regression: passes before the change
        word = f"stack {RUNNER} and bucket some-other-bucket"
        self.failed_update(word)
        self.assertEqual(self.receipt().get("retained", ""), word)


class StaysForAnotherSetupCase(b1019.RetainedBase):
    """a runner that stays because another setup uses it leaves the receipt's word."""

    build_env = RunnerUpdateBase.build_env

    def test_issue1048_a_runner_whose_build_runs_leaves_the_word(self) -> None:
        word = self.retained_first()
        bid = self.seed_build("IN_PROGRESS", self.build_env(self.commit(), SETUP_ACTION="bootstrap-template"))
        self.set_scenario(faults=[], template_build={"hang": True})
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: the runner stays: another setup's build uses it")
        self.assertIn(bid, self.said(p))
        self.assertEqual(self.receipt().get("retained", ""), word, "the runner stands, so the word stays")
        code, out = self.status_lines()
        self.assertEqual(code, 8, out)
        self.assertIn(f"RETAINED {word}", out)

    def test_issue1048_a_runner_under_another_setups_lock_leaves_the_word(self) -> None:
        word = self.retained_first()
        self.set_scenario(faults=[], on_call=[{"match": f"ssm put-parameter --name {setup_fake_aws.LOCK_PARAM}",
                                               "params": {setup_fake_aws.LOCK_PARAM: dict(setup_fake_aws.PROJECT_TAGS)}}])
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: the runner stays: another setup holds the deploy lock")
        self.assertIn("another setup holds the deploy lock", self.said(p))
        self.assertEqual(self.receipt().get("retained", ""), word, "the runner stands, so the word stays")
        code, out = self.status_lines()
        self.assertEqual(code, 8, out)


class OtherNamePlanCase(b1010.StageBase):
    """the plan's note for a stack of another name under the stage's prefix promises no deploy."""

    NOTE = ("note: the stack {name} is REVIEW_IN_PROGRESS and holds no resource; its name is not the name of a stack of the stage, so no deploy of "
            "the stage makes it, and teardown does not remove it while it stands in this state")

    def test_issue1048_the_plan_of_an_update_promises_no_deploy_for_another_name(self) -> None:
        self.deployed()
        self.commit_more()
        self.seed(b1010.REPORTS)
        p = self.run_full(*self.UPDATE)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(self.NOTE.format(name=b1010.REPORTS), said)
        self.assertNotIn(b1010.PLAN_NOTE.format(name=b1010.REPORTS), said)

    def test_issue1048_the_nine_names_keep_their_note(self) -> None:
        # regression: passes before the change
        self.deployed()
        self.commit_more()
        self.seed(b1010.NETWORK)
        p = self.run_full(*self.UPDATE)
        self.assertIn(b1010.PLAN_NOTE.format(name=b1010.NETWORK), self.flat_all(p), self.out(p))


class PreviousNameRunnerCase(b1010.StageBase):
    """status and doctor name a runner stack of the previous names that an interrupted deploy left (REVIEW_IN_PROGRESS, no tag), on a line
    of a left stack: their exit codes and every other line stay as they are, and a full setup is not refused for it."""

    START = f"the runner stack {OLD_RUNNER} of the previous names is REVIEW_IN_PROGRESS and shows no tag: a deploy that was interrupted left it."
    EMPTY = START + " It holds no resource, and ./setup.sh --teardown removes it."
    HOLDS = (START + " It holds resources (counted: 1), so ./setup.sh --teardown stops before it deletes anything while the stack stands so. Look at the "
             f"stack in the CloudFormation console (account {setup_fake_aws.ACCOUNT}, Region us-east-1).")

    def seed_old(self, status: str = "REVIEW_IN_PROGRESS", tags=None, **kw) -> None:
        w = self.open_world()
        w.w["stacks"][OLD_RUNNER] = {"outputs": {}, "tags": dict(tags or {}), "status": status, **kw}
        w.save()
        self.mark = len(self.calls())

    def unseed_old(self) -> None:
        w = self.open_world()
        w.w["stacks"].pop(OLD_RUNNER, None)
        w.save()

    def test_issue1048_status_and_doctor_name_the_left_runner_stack_of_the_previous_names(self) -> None:
        for command, label in ((self.STATUS, "  left:     "), (self.DOCTOR, "WARN left-stack ")):
            with self.subTest(command=command[0]):
                before = self.run_full(*command)
                self.seed_old()
                p = self.run_full(*command)
                self.unseed_old()
                self.assertEqual(self.labelled(p, label), [self.EMPTY], self.out(p))
                self.assertEqual(self.lines_but(p, label), before.stdout.splitlines(), "every other line is that of the same command without the stack")
                self.assertEqual(p.returncode, before.returncode, "and so is the exit code")
                self.assertEqual(self.changes(), [], "a read changes nothing")

    def test_issue1048_a_stack_that_holds_a_resource_is_named_with_the_count(self) -> None:
        self.seed_old(resources=list(b1020.LEFT_RESOURCE))
        p = self.run_full(*self.STATUS)
        self.assertEqual(self.labelled(p, "  left:     "), [self.HOLDS], self.out(p))

    def test_issue1048_a_teardown_removes_what_the_line_names(self) -> None:
        self.seed_old()
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIsNone(self.state_of(OLD_RUNNER))

    def test_issue1048_a_stack_of_that_name_with_a_tag_or_in_another_state_gets_no_such_line(self) -> None:
        # regression: a stack that shows a tag of another owner is another's, and one in another state is not one an interrupted deploy left
        for status, tags in (("REVIEW_IN_PROGRESS", {"owner": "somebody-else"}), ("CREATE_COMPLETE", {})):
            with self.subTest(status=status):
                self.seed_old(status, tags)
                p = self.run_full(*self.STATUS)
                self.assertNotIn("of the previous names is REVIEW_IN_PROGRESS", p.stdout, self.out(p))


if __name__ == "__main__":
    unittest.main()
