"""`./setup.sh --teardown` and a runner stack that an interrupted deploy left in REVIEW_IN_PROGRESS, driven without a terminal against the
stand-in AWS CLI.

`aws cloudformation deploy` makes a change set and then executes it. A deploy of the runner stack `hamh-setup-runner` that ends between its two
steps leaves the stack in REVIEW_IN_PROGRESS, without a template, a resource or an output. A run in a test account on 2026-11-30 showed that such a
stack shows no tag either, also when its change set was made with tags, and that CloudFormation takes one delete call for it.

Before this change teardown left such a stack. It knew the runner stack by its project tag and by the bucket its outputs name, the stack shows
neither, so teardown kept it, said "kept: stack hamh-setup-runner was not touched (it does not carry the tag ..., or its SetupBucket output is
not ...)" without naming the state, and ended with 0: the account kept a stack of setup's own name after a teardown.

These cases pin what teardown does now:

- a stack of the runner's exact name that stands in REVIEW_IN_PROGRESS and shows no tag at all is setup's own stack that was left. Teardown reads
  what it holds with the one read of this state (the count of the stack's resources, where the whole answer 0 is the one answer read as empty).
  When it holds no resource, the plan names it, and after the question teardown deletes it by its exact name with one delete call, at the place of
  the runner in its order (before the stage's stacks), and says that the stack is deleted. No bucket is emptied: the stack has none
  (`LeftRunnerTeardownCase`);
- one that holds a resource, or whose resources cannot be read, is never treated as empty: teardown ends at once, before its plan, with exit 7 or
  exit 1, and nothing is deleted, of the stage either (`NotEmptyRunnerCase`);
- what the stack holds is read once more right before its delete call: one that holds a resource by then, or whose resources cannot be read by
  then, is not deleted, is named with what was found, and the run ends with exit 8 (`CountAtTheDeleteCase`; `StillEmptyCase` at the level of the
  helper);
- a stack of that name that shows a tag of any key, or that stands in another state without the bucket's output, is kept as before, and the
  `kept:` line names its state. A stack whose name differs from the runner's is never looked at (`KeptRunnerCase`);
- the confirmed plan is the limit: a stack that appears after it is not touched (`LateRunnerCase`);
- the delete pass reads the stack again and deletes it only when that read still finds it in REVIEW_IN_PROGRESS without a tag: a stack that the plan
  named and that is in another state, shows a tag, is a runner with its bucket or is gone by then gets no delete call (`ChangedRunnerCase`);
- with a stack under both generations of names in one teardown, what the delete pass of one generation noted about its stack (the read right
  before its delete held it; its delete call was taken) is set back before the pass of the next one, so each stack's result says what happened
  to that stack (`TwoGenerationsCase`);
- the look at the deploy lock stands in front of this delete as in front of every delete of teardown: while a setup holds the lock, teardown
  ends with exit 7 and deletes nothing (`LockRuleCase`);
- a runner with its bucket is removed as before, with the calls it had (`RunnerUnchangedCase`).

`PlanHeadCase` and `PlanHeadRunCase` hold the head sentence of teardown's plan, which names the stacks that show no tag when the plan holds a line of one.
`OtherNameLeftCase` and `LeftWordsCase` hold a small point that rides with this item: what `--status` and `--doctor` say of a left stack under the
stage's prefix whose name is none of the nine names of the stage's stacks.

`RunnerReadCase`, `RunnerBusyCase` and `RunnerPlanCase` play, at the level of the helper, the answers that the stand-in account does not give. The
stand-in plays the state as that run showed it: a stack that a test seeds with the status alone has no output, shows no tag, stays in the state at
every look and holds no resource, and one delete call for it is taken and the stack is gone by its name at once (`StandInRunnerCase`).
"""

from __future__ import annotations

import subprocess  # nosec B404: a test starts the stand-in AWS CLI with an argument list, never a shell
import unittest

import setup_fake_aws
import test_setup_b1010_stage_stack_in_review as b1010
from setup_waits import limit
from test_setup_full_units import HelperCase
from test_setup_update_runner import fake_now

RUNNER = "hamh-setup-runner"
OLD_RUNNER = setup_fake_aws.leg(RUNNER)
PROJECT = setup_fake_aws.PROJECT_TAGS["project"]
BUCKET = f"hamh-setup-{setup_fake_aws.ACCOUNT}-us-east-1"
RIP = "REVIEW_IN_PROGRESS"
# setup installs the runner stack with these two tags
RUNNER_TAGS = {"project": PROJECT, "managed-by": "setup.sh"}
# a tag row of any key keeps the stack: another's tag, each half of setup's pair, and the pair
TAG_SHAPES = ({"owner": "somebody-else"}, {"project": PROJECT}, {"managed-by": "setup.sh"}, dict(RUNNER_TAGS))
# names that differ from the runner's by one character
NEAR_NAMES = ("hamh-setup-runne", "hamh-setup-runner2", "hamh-setup-runners", "hamh-setup-runnes", "xhamh-setup-runner", "Hamh-setup-runner")
LEFT_RESOURCE = [{"logical": "LeftBucket", "type": "AWS::S3::Bucket", "id": "left-by-something-else"}]
# network resources of a stack: the kinds that teardown retains when a stack of the stage failed to delete them and it deletes the stack again
LEFT_SUBNET = [{"logical": "LeftSubnet", "type": "AWS::EC2::Subnet", "id": "subnet-0left0by0something0else"}]
LEFT_GROUP = [{"logical": "LeftGroup", "type": "AWS::EC2::SecurityGroup", "id": "sg-0left0by0something0else"}]
DENIED = "An error occurred (AccessDenied) when calling the ListStackResources operation: this identity may not list the stack's resources"
REFUSED_DELETE = ("An error occurred (ValidationError) when calling the DeleteStack operation: Stack [{name}] cannot be deleted while in status "
                  "REVIEW_IN_PROGRESS")
STATE_DENIED = "An error occurred (AccessDenied) when calling the DescribeStacks operation: this identity may not describe the stack"
# the line of teardown's plan, its dry-run line and what it says when the stack is gone
PLAN = ("stack {name} (REVIEW_IN_PROGRESS: it holds no resource and shows no tag; a deploy that was interrupted left it, and nothing is changing "
        "it; it is no runner and has no bucket, and it is deleted first)")
WOULD = "would delete the stack {name}, which holds no resource (a deploy that was interrupted left it; it has no bucket)"
DELETED = "ok stack {name} deleted"
# what teardown says of a stack of the runner's name that it keeps: the state first
KEPT = ("kept: stack {name} was not touched (it is {state}; it does not carry the tag project={project}, or its SetupBucket output is not "
        "{bucket})")
KEPT_UNREAD = ("kept: stack {name} was not touched (its state could not be read; it does not carry the tag project={project}, or its SetupBucket "
               "output is not {bucket})")
KEPT_BEFORE = ("kept: stack {name} was not touched (it does not carry the tag project={project}, or its SetupBucket output is not {bucket})")
LATE = "The stack {name} appears after plan confirmation and is not touched. Run ./setup.sh --teardown again to see it in a plan."
LATE_RUNNER = "Runner stack {name} appears after plan confirmation and is not touched. Run ./setup.sh --teardown again to see it in a plan."
# the twin of the late warning: the confirmed plan named the stack for deletion, and the delete pass finds a stack of that name that it does not
# delete; the kept: line of the result follows
NOT_AS_PLANNED = "is not deleted, though the plan named it for deletion"
CHANGED = ("The stack {name} " + NOT_AS_PLANNED + ": it is no longer in REVIEW_IN_PROGRESS without a tag, as the plan saw it. Its kept: line below "
           "says what it is now.")
CHANGED_UNREAD = ("The stack {name} " + NOT_AS_PLANNED + ": its state could not be read after the plan was confirmed. Its kept: line below says "
                  "so.")
LEFT = "LEFT: stack {name} is still there (REVIEW_IN_PROGRESS)"
# the first read of the runner stack that the delete pass makes: the first one after the look at the deploy lock, which stands before the plan
DELETE_PASS_READ = f"describe-stacks --stack-name {RUNNER} --query Stacks[0].Outputs"
# what teardown says when the read right before a delete call finds that a stack of the plan no longer holds nothing: the warning, and the reason
# that the result gives for the stack
NOT_DELETED = b1010.NOT_DELETED
HELD_NOW = b1010.HELD_NOW
UNREAD_NOW = b1010.UNREAD_NOW
WHY_HELD = b1010.WHY_HELD
WHY_UNREAD = b1010.WHY_UNREAD
GONE_NOW = b1010.GONE_NOW
COULD_NOT_BE_READ = b1010.COULD_NOT_BE_READ
UNCLEAR_NOW = ("what it holds could not be read right before its delete (the count of its resources was asked for and the answer is not one number: "
               "{shown}). It held nothing when the plan was made.")
# the LEFT: line of a stack whose delete call was taken and that is still there at the last read: its delete had not finished
STARTED = ("LEFT: stack {name} is still there ({state}): its delete was started and had not finished in the time the AWS CLI waits. Look at the stack "
           f"in the CloudFormation console (account {setup_fake_aws.ACCOUNT}, Region us-east-1) to see whether it is gone by now.")
# the LEFT: line of a stack whose delete call was taken and that stands in DELETE_FAILED at the last read: a delete that failed has ended
FAILED = ("LEFT: stack {name} is still there (DELETE_FAILED): its delete was started and failed. Look at the stack in the CloudFormation console "
          f"(account {setup_fake_aws.ACCOUNT}, Region us-east-1) to see why.")
COULD_NOT_BE_DELETED = "the stack {name} could not be deleted (DELETE_FAILED)"
NOT_FINISHED = "did not finish deleting in the time the AWS CLI waits"
# the last sentence of the LEFT: line of such a stack: a teardown that meets it again ends before its plan, so the line does not promise a plan
LOOK_FIRST = (f"Look at the stack in the CloudFormation console (account {setup_fake_aws.ACCOUNT}, Region us-east-1) before you run "
              "./setup.sh --teardown again.")
# (S1) what --status and --doctor say of a stack in REVIEW_IN_PROGRESS that holds no resource and whose name, under the stage's prefix, is none of the
# nine names of the stage's stacks: no deploy of the stage makes it. The line is shown only for a stack in this state, and such a stack shows no
# tag; teardown takes a stack without the stage's tags only by one of the nine names, so it does not remove this one while it stands in this state
OTHER_NAME = ("the stack {name} is REVIEW_IN_PROGRESS and holds no resource: a change set was made for it and has not been executed. Its name is not "
              "the name of a stack of the stage, so it is not counted as one: no deploy of the stage makes it, and teardown does not remove it "
              "while it stands in this state.")
PROMISE = "the next deploy of the stage makes it"
RUNNING_PROMISE = "the deploy that is running now"
# names under the stage's prefix that are none of the nine
OTHER_NAMES = (b1010.REPORTS, "hamh-direct-networks", "hamh-direct-network-2", "hamh-direct-net", "hamh-direct-Network", "hamh-direct-")
# `pf_left_words` alone: the sentence for a name, without and with the id of a build that is running
WORDS_SNIPPET = r"""
STAGE=direct
pf_left_words "$NAME" "$BUILD"
"""
# the head sentence of the plan, without and with a line of a stack that shows no tag
HEAD = ("The stage's resources are the stacks named hamh-direct-* that carry the tags project=" + PROJECT + " and stage=direct, what those stacks "
        "list, and what carries the same tags.")
HEAD_BARE = ("The stage's resources are the stacks named hamh-direct-* that carry the tags project=" + PROJECT + " and stage=direct, the stacks "
             "below that show no tag (setup's own by their exact name and their state), what those stacks list, and what carries the same tags.")
EMPTIES_A_BUCKET = (["s3api", "list-object-versions"], ["s3api", "delete-objects"], ["s3", "rm"])


def outputs_read(name: str = RUNNER) -> list:
    """Teardown's first read of the runner stack: its outputs."""
    return ["cloudformation", "describe-stacks", "--stack-name", name, "--query", "Stacks[0].Outputs[].[OutputKey,OutputValue]", "--output", "text"]


def tag_read(name: str = RUNNER) -> list:
    return ["cloudformation", "describe-stacks", "--stack-name", name, "--query", "Stacks[0].Tags[].[Key,Value]", "--output", "text"]


def state_read(name: str = RUNNER) -> list:
    """The read of the state of a stack of the runner's name that is no runner with its bucket."""
    return ["cloudformation", "describe-stacks", "--stack-name", name, "--query", "Stacks[0].StackStatus", "--output", "text"]


def count_read(name: str = RUNNER) -> list:
    """The one read of what a stack holds, with the arguments of the read of the runner stack."""
    return ["cloudformation", "list-stack-resources", "--stack-name", name, "--query", "length(StackResourceSummaries)", "--output", "text"]


def failed_rows(resources: list) -> list:
    """The rows of a stack's resources that failed to delete, as the stand-in keeps them: logical id, type, physical id."""
    return [[r["logical"], r["type"], r["id"]] for r in resources]


def delete_call(name: str = RUNNER) -> list:
    return ["cloudformation", "delete-stack", "--stack-name", name]


class RunnerBase(b1010.StageBase):
    """An account of the stand-in, a stack of the runner's name seeded in a state, then teardown."""

    DRY = ("--teardown", "--profile", "work", "--region", "us-east-1", "--dry-run")

    def left(self, name: str = RUNNER, status: str = RIP, tags=None, **kw) -> None:
        """A stack of the runner's name as a deploy that was interrupted leaves it: the state, no output, no resource and no tag. `tags` puts those
        tags on it; `status` another state."""
        w = self.open_world()
        w.w["stacks"][name] = {"outputs": {}, "tags": dict(tags or {}), "status": status, **kw}
        w.save()
        self.mark = len(self.calls())

    def kept_line(self, state: str, name: str = RUNNER) -> str:
        return KEPT.format(name=name, state=state, project=PROJECT, bucket=BUCKET)

    def named(self, name: str = RUNNER) -> list:
        """The calls since the seed that name the stack."""
        return [c for c in self.normalized_calls()[self.mark:] if name in c]

    def deletes(self) -> list:
        return self.later("cloudformation", "delete-stack")

    def bucket_calls(self) -> list:
        return [c for c in self.normalized_calls()[self.mark:] if c[:2] in EMPTIES_A_BUCKET]

    def assert_as_it_was(self, name: str = RUNNER, status: str = RIP) -> None:
        self.assertEqual(self.state_of(name), status, "the stack is as it was")
        self.assertEqual([c for c in self.deletes() if name in c], [], "no delete call names it")


class LeftRunnerTeardownCase(RunnerBase):
    """The stack holds no resource and shows no tag: teardown names it in its plan and deletes it with one call by its exact name."""

    def test_b1020_teardown_removes_the_stack_that_was_left_and_ends_with_0(self) -> None:
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(RIP, said, "TRIGGER PRESENT: the teardown met the stack that was left")
        self.assertIn(tag_read(), self.later("cloudformation", "describe-stacks"), "TRIGGER PRESENT: teardown read the tags the stack shows")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(PLAN.format(name=RUNNER), said)
        self.assertEqual(self.deletes(), [delete_call()], "one delete call, for setup's own stack by its exact name")
        self.assertIsNone(self.state_of(RUNNER), "the stack is gone")
        self.assertIn(DELETED.format(name=RUNNER), said)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(self.count_reads(), [count_read(), count_read()], "what the stack holds is read before the plan and once more before its delete")

    def test_b1020_the_stack_is_not_kept_and_teardown_does_not_say_that_nothing_is_to_tear_down(self) -> None:
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn("Nothing to tear down", said)
        self.assertNotIn(f"kept: stack {RUNNER}", said, "the stack is not named as kept")
        self.assertNotIn("Removing the runner", said, "it is no runner")
        self.assertNotIn("RETAINED", said)
        self.assertEqual(self.bucket_calls(), [], "the stack has no bucket, so none is emptied")
        self.assertIsNone(self.state_of(RUNNER), "the stack is gone")

    def test_b1020_the_read_comes_before_the_plan_and_the_delete_after_it(self) -> None:
        self.left()
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.normalized_calls()[self.mark:]
        self.assertLess(calls.index(state_read()), calls.index(count_read()), "the state is read before what the stack holds")
        self.assertLess(calls.index(count_read()), calls.index(delete_call()))
        flat = " ".join(p.stdout.split())
        self.assertLess(flat.index(PLAN.format(name=RUNNER)), flat.index(f"Deleting stack {RUNNER}"), "the plan names the stack before anything is deleted")
        self.assertLess(flat.index(f"Deleting stack {RUNNER}"), flat.index(DELETED.format(name=RUNNER)))

    def test_b1020_beside_a_deployed_stage_the_stack_goes_at_the_place_of_the_runner(self) -> None:
        # the stage of three stacks (network, data, control) and, left beside it, the runner stack: it goes first, as a runner does
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(PLAN.format(name=RUNNER), said)
        deleted = [c[c.index("--stack-name") + 1] for c in self.deletes()]
        self.assertEqual(deleted, [RUNNER, "hamh-direct-control", "hamh-direct-data", "hamh-direct-network"], "each stack once, the runner stack first")
        self.assertEqual([n for n in self.world()["stacks"] if n.startswith("hamh-") and self.state_of(n) != "DELETE_COMPLETE_RETAINED"], [])
        self.assertEqual(self.count_reads(), [count_read(), count_read()], "the two reads of what a stack holds are the runner stack's: before the plan and before its delete")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")

    def test_b1020_a_dry_run_names_the_stack_in_its_plan_and_changes_nothing(self) -> None:
        self.left()
        p = self.run_full(*self.DRY)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(PLAN.format(name=RUNNER), said)
        self.assertIn(WOULD.format(name=RUNNER), said)
        self.assertEqual(self.deletes(), [])
        self.assertEqual(self.changes(), [], "a dry run changes nothing in the account")
        self.assert_as_it_was()

    def test_b1020_a_delete_that_the_service_refuses_is_said_and_the_stack_is_named_as_left(self) -> None:
        # the run in a test account showed that CloudFormation takes a delete call for a stack in this state; should it refuse one, teardown says
        # the service's words, names the stack as left and ends with the exit code of a stack it could not remove
        refused = REFUSED_DELETE.format(name=RUNNER)
        self.set_scenario(faults=[{"match": f"delete-stack --stack-name {RUNNER}", "exit": 254, "stderr": refused}])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assertIn(f"FAILED: could not delete the stack {RUNNER}: {refused}", said)
        self.assertIn(LEFT.format(name=RUNNER) + f": the delete was refused: {refused}", said, "the result names the stack as left, with the service's words")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct")
        self.assertEqual(self.state_of(RUNNER), RIP, "the stack is as it was")
        self.assertEqual(self.deletes(), [delete_call()], "the one delete call that was refused, and no other")
        self.assertNotIn(f"kept: stack {RUNNER}", said, "a stack that teardown tried to delete is not named as kept")
        self.assertNotIn(DELETED.format(name=RUNNER), said)

    def test_b1020_a_stack_left_under_the_previous_names_is_removed_the_same_way(self) -> None:
        self.left(OLD_RUNNER)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(PLAN.format(name=OLD_RUNNER), said)
        self.assertEqual(self.deletes(), [delete_call(OLD_RUNNER)])
        self.assertEqual(self.count_reads(), [count_read(OLD_RUNNER), count_read(OLD_RUNNER)], "read before the plan and once more before its delete")
        self.assertIsNone(self.state_of(OLD_RUNNER), "the stack is gone")

    def test_b1020_status_after_the_teardown_names_nothing_of_the_stack(self) -> None:
        self.left()
        before = self.run_full(*self.STATUS)
        self.assertIn(f"the stack {RUNNER} is REVIEW_IN_PROGRESS", before.stdout, "TRIGGER PRESENT: status names the stack that was left")
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        after = self.run_full(*self.STATUS)
        self.assertNotIn(RIP, after.stdout + after.stderr, "nothing of the stack is left to name")


class NotEmptyRunnerCase(RunnerBase):
    """The stack holds a resource, or what it holds cannot be read: it is never treated as empty. Teardown ends at once, before its plan, and
    deletes nothing, of the stage either."""

    def assert_ended_before_anything(self, p, code: int) -> str:
        said = self.flat_all(p)
        self.assertEqual(p.returncode, code, self.out(p))
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertEqual(self.state_of(RUNNER), RIP, "the stack is as it was")
        self.assertNotIn("The plan covers the generation", said, "the run ended before its plan")
        self.assertNotIn(PLAN.format(name=RUNNER), said)
        self.assertEqual(self.count_reads(), [count_read()], "one read of what the stack holds")
        return said

    def test_b1020_a_stack_that_holds_a_resource_ends_teardown_with_exit_7(self) -> None:
        self.left(resources=LEFT_RESOURCE)
        said = self.assert_ended_before_anything(self.run_full(*self.TEAR), 7)
        self.assertIn(f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", said)
        self.assertIn("This one is not empty, so teardown does not go on. Nothing is deleted.", said)

    def test_b1020_a_stack_whose_resources_cannot_be_read_ends_teardown_with_exit_1(self) -> None:
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {RUNNER} --query length(StackResourceSummaries)", "exit": 254, "stderr": DENIED}])
        self.left()
        said = self.assert_ended_before_anything(self.run_full(*self.TEAR), 1)
        self.assertIn(f"could not read what the stack {RUNNER} holds (it is REVIEW_IN_PROGRESS): {DENIED}", said)
        self.assertIn("CloudFormation is not changing it, so teardown did not wait for it. Nothing is deleted.", said)

    def test_b1020_beside_a_deployed_stage_nothing_of_the_stage_is_deleted_either(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        self.left(resources=LEFT_RESOURCE)
        said = self.assert_ended_before_anything(self.run_full(*self.TEAR), 7)
        self.assertIn(f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", said)
        for name in setup_fake_aws.STAGE_STACKS:
            self.assertEqual(self.state_of(name), "CREATE_COMPLETE", f"{name} is as it was")

    def test_b1020_a_dry_run_ends_the_same_way(self) -> None:
        self.left(resources=LEFT_RESOURCE)
        self.assert_ended_before_anything(self.run_full(*self.DRY), 7)


class KeptRunnerCase(RunnerBase):
    """Which stack teardown takes for the runner stack that was left: the one of the runner's exact name, in REVIEW_IN_PROGRESS, that shows no tag
    at all. Every other stack of that name that is no runner with its bucket is kept, as before, and the `kept:` line names its state; a stack of
    another name is never looked at."""

    def assert_kept(self, p, state: str, name: str = RUNNER) -> str:
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(self.kept_line(state, name), said, self.out(p))
        self.assertIn("Nothing to tear down", said)
        self.assertIn(state_read(name), self.later("cloudformation", "describe-stacks"), "its state was read")
        self.assertEqual(self.count_reads(), [], "what a stack that is kept holds is not read")
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertEqual(self.state_of(name), state, "the stack is as it was")
        self.assertNotIn(PLAN.format(name=name), said)
        return said

    def test_b1020_a_stack_in_review_that_shows_a_tag_of_any_key_is_kept_and_named_with_its_state(self) -> None:
        for tags in TAG_SHAPES:
            with self.subTest(tags=tags):
                self.left(tags=tags)
                self.assert_kept(self.run_full(*self.TEAR), RIP)

    def test_b1020_a_stack_in_another_state_without_the_bucket_s_output_is_kept_and_named_with_its_state(self) -> None:
        for status in ("ROLLBACK_COMPLETE", "CREATE_FAILED", "DELETE_FAILED", "CREATE_COMPLETE"):
            for tags in ({}, dict(RUNNER_TAGS)):
                # issue 1048: setup's own stack in ROLLBACK_COMPLETE with both of its tags and no live resource is deleted
                # (test_setup_issue1048_followups.py); with one of the two tags it is kept as before
                if status == "ROLLBACK_COMPLETE" and tags:
                    tags = {"project": PROJECT}
                with self.subTest(status=status, tags=tags):
                    self.left(status=status, tags=tags)
                    self.assert_kept(self.run_full(*self.TEAR), status)

    def test_b1020_a_runner_stack_that_names_another_bucket_is_kept_and_named_with_its_state(self) -> None:
        self.left(status="CREATE_COMPLETE", tags=dict(RUNNER_TAGS), outputs={"SetupBucket": "a-bucket-of-somebody-else"})
        self.assert_kept(self.run_full(*self.TEAR), "CREATE_COMPLETE")

    def test_b1020_a_stack_whose_name_differs_by_one_character_is_never_looked_at(self) -> None:
        for name in NEAR_NAMES:
            self.left(name)
        self.mark = len(self.calls())
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("Nothing to tear down", said)
        self.assertEqual(self.count_reads(), [], "no stack was read for what it holds")
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        for name in NEAR_NAMES:
            self.assertEqual(self.state_of(name), RIP, f"{name} is as it was")
            self.assertEqual(self.named(name), [], f"no call names {name}")
            self.assertNotIn(name + " ", said + " ")

    def test_b1020_a_state_that_cannot_be_read_keeps_the_stack_and_the_run_is_incomplete(self) -> None:
        self.set_scenario(faults=[{"match": f"describe-stacks --stack-name {RUNNER} --query Stacks[0].StackStatus", "exit": 254, "stderr": STATE_DENIED}])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assertIn(f"could not read the state of the runner stack: {STATE_DENIED}", said)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct")
        self.assertEqual(self.count_reads(), [], "a stack whose state is not known is not read for what it holds")
        self.assertEqual(self.deletes(), [])
        self.assert_as_it_was()

    def test_b1020_a_stack_that_no_plan_named_for_deletion_is_kept_without_a_warning_beside_a_stage_that_is_torn_down(self) -> None:
        # beside a deployed stage the delete pass runs. The stack of the runner's name was kept from the first read on, so the plan never named it for
        # deletion: it gets its kept: line, and no line says that a stack of the plan was not deleted or that a delete of it was started
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        # issue 1048: with both of setup's tags such a stack is deleted, so the stack that no plan names carries one of the two
        self.left(status="ROLLBACK_COMPLETE", tags={"project": PROJECT})
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual([c[c.index("--stack-name") + 1] for c in self.deletes()], ["hamh-direct-control", "hamh-direct-data", "hamh-direct-network"],
                         "TRIGGER PRESENT: the delete pass ran, and no delete call names the stack")
        self.assertNotIn(PLAN.format(name=RUNNER), said, "TRIGGER PRESENT: the plan did not name the stack")
        self.assertIn(self.kept_line("ROLLBACK_COMPLETE"), said)
        self.assertNotIn(NOT_AS_PLANNED, said, "a stack that no plan named for deletion is kept without that warning")
        self.assertNotIn(f"LEFT: stack {RUNNER}", said, "and it is not named as left")
        self.assertEqual(self.state_of(RUNNER), "ROLLBACK_COMPLETE", "the stack is as it was")


class LateRunnerCase(RunnerBase):
    """The confirmed plan is the limit of what teardown deletes: a stack of the runner's name that an interrupted deploy leaves after the plan was
    made is not touched. The stand-in makes it appear at the first list of stacks after the look at the deploy lock, which follows the read of the
    runner stack that the plan rests on."""

    def test_b1020_a_stack_that_appears_after_the_plan_is_not_taken(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True,
                          on_call=[{"match": "cloudformation list-stacks", "armed_by": "deploy-lock", "stack_left": RUNNER}])
        self.mark = len(self.calls())
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(self.state_of(RUNNER), RIP, "TRIGGER PRESENT: the stack appeared while teardown ran, and it is still there")
        self.assertNotIn(PLAN.format(name=RUNNER), said, "TRIGGER PRESENT: the plan did not name it")
        self.assertIn(LATE.format(name=RUNNER), said)
        self.assertEqual([c for c in self.deletes() if RUNNER in c], [], "no delete call names it")
        self.assertEqual(self.count_reads(), [], "and what it holds is not read")
        self.assertIn(LEFT.format(name=RUNNER), said, "the result names it as left")
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assertEqual([c[c.index("--stack-name") + 1] for c in self.deletes()], ["hamh-direct-control", "hamh-direct-data", "hamh-direct-network"],
                         "the stacks of the confirmed plan are deleted")


class ChangedRunnerCase(RunnerBase):
    """The delete pass deletes the stack that was left only when its own read still finds it as the plan named it: in REVIEW_IN_PROGRESS without a
    tag. In every case here the confirmed plan names the stack for deletion, and the stack changes before the delete pass reads it: the stand-in's
    event fires at the first read of the runner stack after the look at the deploy lock, and the plan rests on the reads before that look. Whatever
    the stack is by then, no delete call names it."""

    def changed(self, **event):
        self.set_scenario(on_call=[{"match": DELETE_PASS_READ, "armed_by": "deploy-lock", **event}])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(PLAN.format(name=RUNNER), said, "TRIGGER PRESENT: the confirmed plan named the stack for deletion")
        self.assertEqual(self.count_reads(), [count_read()], "TRIGGER PRESENT: the plan rests on the one read of what the stack held")
        self.assertEqual([c for c in self.deletes() if RUNNER in c], [], "no delete call names the stack that changed")
        self.assertNotIn(DELETED.format(name=RUNNER), said)
        return p, said

    def assert_kept_with_its_state(self, p, said: str, state: str) -> None:
        self.assertEqual(self.state_of(RUNNER), state, "TRIGGER PRESENT: the stack changed while teardown ran, and it is as the change left it")
        self.assertIn(self.kept_line(state), said, "the stack is kept and named with the state it has now")
        self.assertEqual(said.count(CHANGED.format(name=RUNNER)), 1, "one warning says that a stack that the plan named for deletion was not deleted")
        self.assertLess(said.index(CHANGED.format(name=RUNNER)), said.index(self.kept_line(state)), "the warning stands before the result and its kept: line")
        self.assertNotIn(LEFT.format(name=RUNNER), said)
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.bucket_calls(), [], "no bucket is emptied")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_stack_that_is_in_another_state_by_the_delete_pass_is_not_deleted(self) -> None:
        p, said = self.changed(stack_left=RUNNER, status="CREATE_IN_PROGRESS")
        self.assert_kept_with_its_state(p, said, "CREATE_IN_PROGRESS")

    def test_b1020_a_stack_that_shows_a_tag_by_the_delete_pass_is_not_deleted(self) -> None:
        p, said = self.changed(stack_left=RUNNER, tags={"owner": "somebody-else"})
        self.assertEqual(self.world()["stacks"][RUNNER]["tags"], {"owner": "somebody-else"}, "TRIGGER PRESENT: the stack shows a tag now")
        self.assert_kept_with_its_state(p, said, RIP)

    def test_b1020_a_stack_that_failed_to_delete_with_tags_and_a_resource_by_the_delete_pass_is_not_deleted(self) -> None:
        p, said = self.changed(stack_left=RUNNER, status="DELETE_FAILED", tags=RUNNER_TAGS, resources=LEFT_RESOURCE)
        self.assert_kept_with_its_state(p, said, "DELETE_FAILED")

    def test_b1020_a_runner_with_its_bucket_that_stands_there_by_the_delete_pass_is_not_touched(self) -> None:
        p, said = self.changed(runner_made=True)
        self.assertEqual(self.state_of(RUNNER), "CREATE_COMPLETE", "TRIGGER PRESENT: a runner stands under the name now")
        self.assertIn(BUCKET, self.world()["buckets"], "its bucket is there")
        self.assertIn(LATE_RUNNER.format(name=RUNNER), said, "the plan named no runner, so the runner is left and said to be late")
        self.assertNotIn(NOT_AS_PLANNED, said, "the late warning of the runner is the one warning of this stack")
        self.assertIn(f"LEFT: stack {RUNNER} is still there", said, "the result names it as left")
        self.assertNotIn(LEFT.format(name=RUNNER), said, "and does not call it a stack in REVIEW_IN_PROGRESS")
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.bucket_calls(), [], "the runner's bucket is not emptied")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_that_is_gone_by_the_delete_pass_gets_no_delete_call(self) -> None:
        p, said = self.changed(stack_gone=RUNNER)
        self.assertIsNone(self.state_of(RUNNER), "TRIGGER PRESENT: the stack is gone, and teardown made no delete call for it")
        self.assertNotIn(f"kept: stack {RUNNER}", said, "nothing is kept")
        self.assertNotIn(f"LEFT: stack {RUNNER}", said, "and nothing is left")
        self.assertNotIn(NOT_AS_PLANNED, said, "a stack that is gone was not left by the delete pass: there is nothing to warn of")
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_beside_a_deployed_stage_the_stacks_of_the_plan_go_and_the_stack_that_changed_stays(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        p, said = self.changed(stack_left=RUNNER, status="CREATE_IN_PROGRESS")
        self.assertEqual(self.state_of(RUNNER), "CREATE_IN_PROGRESS", "TRIGGER PRESENT: the stack changed while teardown ran")
        self.assertIn(self.kept_line("CREATE_IN_PROGRESS"), said)
        self.assertEqual(said.count(CHANGED.format(name=RUNNER)), 1, "one warning says that a stack that the plan named for deletion was not deleted")
        self.assertEqual([c[c.index("--stack-name") + 1] for c in self.deletes()], ["hamh-direct-control", "hamh-direct-data", "hamh-direct-network"],
                         "the stacks of the stage that the plan named are deleted, and no other")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_stack_whose_state_cannot_be_read_by_the_delete_pass_is_not_deleted_and_the_warning_says_so(self) -> None:
        # the state is read for the plan, and every later read of it is refused: the delete pass cannot tell what the stack is, so it leaves it
        self.set_scenario(faults=[{"match": f"describe-stacks --stack-name {RUNNER} --query Stacks[0].StackStatus", "exit": 254, "stderr": STATE_DENIED,
                                   "after": 1}])
        p, said = self.changed(stack_left=RUNNER)
        self.assertEqual(self.state_of(RUNNER), RIP, "the stack is as it was")
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(said.count(CHANGED_UNREAD.format(name=RUNNER)), 1, "one warning says that the stack of the plan was not deleted, and why")
        self.assertNotIn(CHANGED.format(name=RUNNER), said, "nothing says that the stack changed: its state is not known")
        self.assertIn(KEPT_UNREAD.format(name=RUNNER, project=PROJECT, bucket=BUCKET), said)
        self.assertEqual(p.returncode, 8, self.out(p))


class CountAtTheDeleteCase(RunnerBase):
    """What the stack that was left holds is read once more right before its delete call, and only a stack that holds nothing by that read is
    deleted. In the first cases the confirmed plan names the stack for deletion, and by the delete pass the stack holds a resource, or what it
    holds cannot be read, while its state and its missing tags are as the plan saw them: no delete call is made, teardown says what it found, and
    the run ends as a teardown that left something ends. A stack that holds nothing at both reads is deleted with the calls it had and that one
    read more. `test_setup_b1010_stage_stack_in_review.py` holds the same for a stack of the stage (`LeftCountAtTheDeleteCase`)."""

    def by_its_delete(self, **event):
        self.set_scenario(on_call=[{"match": DELETE_PASS_READ, "armed_by": "deploy-lock", "stack_left": RUNNER, **event}])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(PLAN.format(name=RUNNER), said, "TRIGGER PRESENT: the confirmed plan named the stack for deletion: it held nothing then")
        return p, said

    def assert_left_as_it_is(self, p, said: str, why: str) -> None:
        self.assertEqual(self.state_of(RUNNER), RIP, "the stack stands in the state the plan saw")
        self.assertEqual(self.world()["stacks"][RUNNER]["tags"], {}, "and shows no tag")
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertEqual(self.bucket_calls(), [], "no bucket is emptied")
        self.assertNotIn(DELETED.format(name=RUNNER), said)
        self.assertNotIn(f"kept: stack {RUNNER}", said, "a stack of the plan that teardown did not delete is not named as kept")
        self.assertIn(LEFT.format(name=RUNNER) + f": {why}. " + LOOK_FIRST, said, "the result names the stack as left, with what was found")
        self.assertNotIn("again to see it in a plan", said, "a teardown that meets this stack again ends before its plan")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct: see the lines above$")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_that_holds_a_resource_by_its_delete_is_not_deleted(self) -> None:
        p, said = self.by_its_delete(resources=LEFT_RESOURCE)
        self.assertEqual(self.deletes(), [], "no delete call is made for a stack that holds a resource")
        self.assertEqual((self.world()["stacks"].get(RUNNER) or {}).get("resources"), LEFT_RESOURCE, "TRIGGER PRESENT: the stack holds a resource now")
        self.assertEqual(self.count_reads(), [count_read(), count_read()], "what it holds is read before the plan and once more before its delete")
        self.assertIn(NOT_DELETED.format(name=RUNNER) + HELD_NOW.format(count=1), said)
        self.assertEqual(said.count(NOT_DELETED.format(name=RUNNER)), 1, "said once")
        self.assert_left_as_it_is(p, said, WHY_HELD.format(count=1))

    def test_b1020_a_stack_whose_resources_cannot_be_read_by_its_delete_is_not_deleted(self) -> None:
        # the first read of what the stack holds, before the plan, answers 0; every later one is refused
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {RUNNER} --query length(StackResourceSummaries)", "exit": 254, "stderr": DENIED,
                                   "after": 1}])
        p, said = self.by_its_delete()
        self.assertEqual(self.count_reads(), [count_read(), count_read()], "TRIGGER PRESENT: the read before the delete was made, and it was refused")
        self.assertIn(NOT_DELETED.format(name=RUNNER) + UNREAD_NOW.format(why=DENIED), said)
        self.assert_left_as_it_is(p, said, WHY_UNREAD)

    def test_b1020_beside_a_deployed_stage_the_stage_goes_and_the_stack_that_holds_a_resource_stays(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        p, said = self.by_its_delete(resources=LEFT_RESOURCE)
        self.assertEqual(self.state_of(RUNNER), RIP, "the stack is as it was")
        self.assertEqual([c[c.index("--stack-name") + 1] for c in self.deletes()], ["hamh-direct-control", "hamh-direct-data", "hamh-direct-network"],
                         "the stacks of the stage are deleted, and no delete call names the stack that holds a resource")
        self.assertIn(LEFT.format(name=RUNNER) + ": " + WHY_HELD.format(count=1) + ". " + LOOK_FIRST, said)
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_that_holds_nothing_at_both_reads_is_deleted_and_the_second_read_stands_right_before_the_delete_call(self) -> None:
        self.left()
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        named = self.named()
        self.assertEqual(named.count(count_read()), 2, "TRIGGER PRESENT: what the stack holds was read twice")
        self.assertEqual(named.count(delete_call()), 1, "one delete call")
        at = named.index(delete_call())
        self.assertEqual(named[at - 1], count_read(), "the call right before the delete call is the read of what the stack holds")
        self.assertEqual(named[at - 4:at - 1], [outputs_read(), tag_read(), state_read()], "after the three reads of the delete pass: outputs, tags, state")
        self.assertLess(named.index(count_read()), at - 4, "the first read of the count stands before the reads of the delete pass: it is the plan's")
        self.assertIsNone(self.state_of(RUNNER), "the stack is gone")


class StillThereAtTheEndCase(RunnerBase):
    """The read right before the delete call held the stack that the plan named, or found it gone, and the stack is no longer what the delete
    pass read. What the result says goes by the last read of the account: a stack of the name that still stands then was named for deletion
    and was not deleted, so it is named as left with what the read found and the run ends with exit 8, whatever state it stands in and whatever
    tags it shows by then. A stack that is gone is not left: the warning says that it no longer exists, and the run ends as a teardown that left
    nothing. The stand-in's event fires at the first read of what the stack holds after the look at the deploy lock: the one right before the
    delete call."""

    AT_THE_READ = " ".join(count_read()[1:6])

    def at_the_read_before_its_delete(self, **event):
        self.set_scenario(on_call=[{"match": self.AT_THE_READ, "armed_by": "deploy-lock", **event}])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(PLAN.format(name=RUNNER), said, "TRIGGER PRESENT: the confirmed plan named the stack for deletion: it held nothing then")
        self.assertEqual(self.count_reads(), [count_read(), count_read()], "TRIGGER PRESENT: the read at the plan, and the one read right before the delete")
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertEqual(self.bucket_calls(), [], "no bucket is emptied")
        return p, said

    def test_b1020_a_stack_that_holds_a_resource_and_left_its_state_by_its_delete_is_named_as_left_and_the_run_ends_with_8(self) -> None:
        # what the service does when the change set that was left is executed: the stack leaves the state, shows its tags and gets resources
        p, said = self.at_the_read_before_its_delete(stack_left=RUNNER, status="CREATE_IN_PROGRESS", tags=RUNNER_TAGS, resources=LEFT_RESOURCE)
        self.assertEqual(self.state_of(RUNNER), "CREATE_IN_PROGRESS", "TRIGGER PRESENT: the stack left the state the plan saw, and it still stands")
        self.assertIn(NOT_DELETED.format(name=RUNNER) + HELD_NOW.format(count=1), said)
        self.assertIn(f"LEFT: stack {RUNNER} is still there (CREATE_IN_PROGRESS): {WHY_HELD.format(count=1)}. " + LOOK_FIRST, said,
                      "the result names the stack as left, with the state it has now and what the read found")
        self.assertNotIn(f"kept: stack {RUNNER}", said, "a stack of the plan that teardown did not delete is not named as kept")
        self.assertNotIn("again to see it in a plan", said)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct: see the lines above$")
        self.assertNotRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_that_is_gone_at_the_read_right_before_its_delete_is_not_left_and_the_warning_says_that_it_no_longer_exists(self) -> None:
        p, said = self.at_the_read_before_its_delete(stack_gone=RUNNER)
        self.assertIsNone(self.state_of(RUNNER), "TRIGGER PRESENT: the stack is gone, and teardown made no delete call for it")
        self.assertIn(NOT_DELETED.format(name=RUNNER) + GONE_NOW, said, "the warning says that the stack no longer exists")
        self.assertNotIn(COULD_NOT_BE_READ, said, "nothing says that a stack that is gone could not be read")
        self.assertNotIn(f"LEFT: stack {RUNNER}", said, "a stack that is gone is not left")
        self.assertNotIn(f"kept: stack {RUNNER}", said)
        self.assertNotIn(DELETED.format(name=RUNNER), said, "teardown did not delete it and does not say so")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_stack_that_appears_under_the_name_after_the_stack_of_the_plan_was_gone_is_kept_as_another_stack(self) -> None:
        # the stack of the plan is gone at the read right before its delete, so nothing is noted about it; a stack that stands under the name
        # when teardown reads the account for its result is another stack, which this run never read and never touched. The previous names hold
        # a left stack too: its delete call, which follows the pass of the first names, arms the event that makes the new stack appear
        self.set_scenario(on_call=[{"match": self.AT_THE_READ, "armed_by": "deploy-lock", "stack_gone": RUNNER},
                                   {"match": DELETE_PASS_READ, "armed_by": f"delete-stack --stack-name {OLD_RUNNER}", "stack_left": RUNNER,
                                    "status": "CREATE_IN_PROGRESS"}])
        self.left(OLD_RUNNER)
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(NOT_DELETED.format(name=RUNNER) + GONE_NOW, said, "TRIGGER PRESENT: the stack of the plan was gone at the read right before its delete")
        self.assertEqual(self.state_of(RUNNER), "CREATE_IN_PROGRESS", "TRIGGER PRESENT: a stack stands under the name at the last read")
        self.assertEqual(self.deletes(), [delete_call(OLD_RUNNER)], "the one delete call is the one under the previous names")
        self.assertIn(self.kept_line("CREATE_IN_PROGRESS"), said, "the new stack is kept and named with its state")
        self.assertNotIn(f"LEFT: stack {RUNNER}", said, "it is not named as a stack of the plan that was left")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_beside_a_deployed_stage_the_stage_goes_and_the_stack_that_left_its_state_is_named_as_left(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        self.set_scenario(on_call=[{"match": self.AT_THE_READ, "armed_by": "deploy-lock", "stack_left": RUNNER, "status": "CREATE_IN_PROGRESS",
                                    "tags": RUNNER_TAGS, "resources": LEFT_RESOURCE}])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual([c[c.index("--stack-name") + 1] for c in self.deletes()], ["hamh-direct-control", "hamh-direct-data", "hamh-direct-network"],
                         "the stacks of the stage are deleted, and no delete call names the stack that holds a resource")
        self.assertIn(f"LEFT: stack {RUNNER} is still there (CREATE_IN_PROGRESS): {WHY_HELD.format(count=1)}. " + LOOK_FIRST, said)
        self.assertNotIn(f"kept: stack {RUNNER}", said)
        self.assertEqual(p.returncode, 8, self.out(p))


class UnfinishedDeleteCase(RunnerBase):
    """The delete call for the stack that was left is taken, and the stack is still being deleted when the AWS CLI stops waiting (the stand-in's
    scenario `delete_unfinished` leaves it in DELETE_IN_PROGRESS and ends the waiter as the AWS CLI's waiter ends when its attempts are used up).
    Teardown touched the stack, so it does not say that the stack was not touched: the result names it as left, says that its delete was started and
    had not finished, and the exit code is 8."""

    def unfinished(self):
        self.set_scenario(delete_unfinished=[RUNNER])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual([c for c in self.deletes() if RUNNER in c], [delete_call()], "TRIGGER PRESENT: the one delete call was made and taken")
        self.assertIn(f"the stack {RUNNER} is DELETE_IN_PROGRESS and did not finish deleting in the time the AWS CLI waits", said,
                      "TRIGGER PRESENT: the wait ended before the stack was gone")
        return p, said

    def test_b1020_a_delete_that_has_not_finished_is_named_as_started_and_the_stack_as_left(self) -> None:
        p, said = self.unfinished()
        self.assertEqual(self.state_of(RUNNER), "DELETE_IN_PROGRESS", "TRIGGER PRESENT: the stack is still being deleted when teardown ends")
        self.assertIn(STARTED.format(name=RUNNER, state="DELETE_IN_PROGRESS"), said)
        self.assertNotIn(f"kept: stack {RUNNER}", said, "teardown does not name a stack whose delete it started as kept")
        self.assertNotIn(f"stack {RUNNER} was not touched", said, "and does not say that it was not touched")
        self.assertNotIn(DELETED.format(name=RUNNER), said)
        self.assertNotIn(NOT_AS_PLANNED, said, "the stack did not change before the delete pass: teardown deleted it as planned")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct: see the lines above$")
        self.assertNotRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_beside_a_deployed_stage_the_stage_goes_and_the_unfinished_delete_is_named(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        p, said = self.unfinished()
        self.assertEqual([c[c.index("--stack-name") + 1] for c in self.deletes()], [RUNNER, "hamh-direct-control", "hamh-direct-data", "hamh-direct-network"],
                         "the stack goes first, and the stacks of the stage are deleted after it")
        self.assertIn(STARTED.format(name=RUNNER, state="DELETE_IN_PROGRESS"), said)
        self.assertNotIn(f"kept: stack {RUNNER}", said)
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_whose_delete_ends_before_the_last_read_is_not_named_as_left(self) -> None:
        # the delete had not finished when the wait ended, and it has by the time teardown reads the account for its result
        self.set_scenario(on_call=[{"match": DELETE_PASS_READ, "armed_by": "wait stack-delete-complete", "stack_gone": RUNNER}])
        p, said = self.unfinished()
        self.assertIsNone(self.state_of(RUNNER), "TRIGGER PRESENT: the stack is gone at the last read")
        self.assertNotIn(f"LEFT: stack {RUNNER}", said, "a stack that is gone is not left")
        self.assertNotIn(f"kept: stack {RUNNER}", said)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_delete_that_has_failed_by_the_last_read_is_named_as_failed(self) -> None:
        # the delete had not finished when the wait ended, and by the time teardown reads the account for its result it has failed
        self.set_scenario(on_call=[{"match": DELETE_PASS_READ, "armed_by": "wait stack-delete-complete", "stack_left": RUNNER, "status": "DELETE_FAILED"}])
        p, said = self.unfinished()
        self.assertEqual(self.state_of(RUNNER), "DELETE_FAILED", "TRIGGER PRESENT: the stack stands in DELETE_FAILED at the last read")
        self.assertIn(FAILED.format(name=RUNNER), said)
        self.assertNotIn(STARTED.format(name=RUNNER, state="DELETE_FAILED"), said, "a delete that failed has ended: nothing says that it had not finished")
        self.assertNotIn(f"kept: stack {RUNNER}", said)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct: see the lines above$")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_delete_that_fails_at_once_is_said_to_have_failed_and_not_to_be_unfinished(self) -> None:
        # the waiter ends on the state DELETE_FAILED: the stand-in's event puts the stack there when the wait begins
        self.set_scenario(delete_unfinished=[RUNNER],
                          on_call=[{"match": f"wait stack-delete-complete --stack-name {RUNNER}", "stack_left": RUNNER, "status": "DELETE_FAILED"}])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(self.deletes(), [delete_call()], "TRIGGER PRESENT: the one delete call was made and taken")
        self.assertEqual(self.state_of(RUNNER), "DELETE_FAILED", "TRIGGER PRESENT: the delete failed")
        self.assertIn(COULD_NOT_BE_DELETED.format(name=RUNNER), said, "the warning says that the stack could not be deleted")
        self.assertNotIn(NOT_FINISHED, said, "nothing says that a delete that failed did not finish")
        self.assertIn(FAILED.format(name=RUNNER), said)
        self.assertNotIn(f"kept: stack {RUNNER}", said)
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_of_the_name_that_teardown_did_not_start_to_delete_keeps_its_kept_line(self) -> None:
        # the same state without a delete call of this run: the stack is another's or an earlier run's, and the line says what it always said
        self.left(status="DELETE_IN_PROGRESS")
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(self.deletes(), [], "TRIGGER PRESENT: this run made no delete call")
        self.assertIn(self.kept_line("DELETE_IN_PROGRESS"), said)
        self.assertNotIn(f"LEFT: stack {RUNNER}", said)
        self.assertEqual(p.returncode, 0, self.out(p))


class TwoGenerationsCase(RunnerBase):
    """One teardown, and both generations of names hold a stack of the runner's name. The delete pass runs once for each generation, the first
    names first, and it notes two things about the stack that was left: that the read right before its delete held it, and that its delete call
    was taken. Both notes are set back at the start of each generation's pass, so the result of a stack under the other names says only what
    happened to that stack. In each case here the pass of the first names sets a note, or the pass of the previous names does; a note that
    stayed set would give the other stack a line that is untrue: a stack that teardown never touched would be named as one whose delete was
    started, and a stack whose delete was refused would get the last sentence of a stack that holds a resource."""

    OLD_NETWORK = setup_fake_aws.leg(b1010.NETWORK)
    OLD_KEPT = dict(project=setup_fake_aws.LEGACY_PROJECT, bucket=setup_fake_aws.leg(BUCKET))
    OLD_LOCK = setup_fake_aws.leg("/hamh/direct/deploy-lock")  # the name of the deploy lock of the previous names: only the look at that lock holds it
    AGAIN_FOR_A_PLAN = ("Run ./setup.sh --teardown again to see it in a plan, or look at the stack in the CloudFormation console "
                        f"(account {setup_fake_aws.ACCOUNT}, Region us-east-1).")

    def tear(self):
        p = self.run_full(*self.TEAR)
        return p, self.flat_all(p)

    def refused_line(self, name: str) -> str:
        return LEFT.format(name=name) + ": the delete was refused: " + REFUSED_DELETE.format(name=name) + ". " + self.AGAIN_FOR_A_PLAN

    def refuse_the_delete_of(self, name: str, **scenario) -> None:
        self.set_scenario(faults=[{"match": f"delete-stack --stack-name {name}", "exit": 254, "stderr": REFUSED_DELETE.format(name=name)}], **scenario)

    def assert_started_and_the_other_kept(self, p, said: str, started: str, kept: str, kept_line: str, stage_stack: str) -> None:
        self.assertEqual(self.deletes(), [delete_call(started), delete_call(stage_stack)],
                         "TRIGGER PRESENT: the one delete call for the stack that was left was taken, and the other names had a delete pass of their own")
        self.assertEqual(self.state_of(started), "DELETE_IN_PROGRESS", "TRIGGER PRESENT: its delete has not finished when teardown ends")
        self.assertIn(STARTED.format(name=started, state="DELETE_IN_PROGRESS"), said)
        self.assertIn(kept_line, said, "the stack under the other names was never touched, and its kept: line says so")
        self.assertNotIn(f"LEFT: stack {kept}", said, "nothing says that the delete of the stack under the other names was started")
        self.assertEqual(said.count("its delete was started"), 1, "one stack's delete was started, and one line says so")
        self.assertNotIn(f"kept: stack {started}", said)
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_an_unfinished_delete_under_the_first_names_leaves_a_kept_stack_under_the_previous_names_its_kept_line(self) -> None:
        # the previous names: a stack of the runner's name that is kept (its first create rolled back, and it shows another's tag), beside a stack
        # of the stage that was left, so that those names have a delete pass of their own after the pass of the first names
        self.set_scenario(delete_unfinished=[RUNNER])
        self.seed(self.OLD_NETWORK)
        self.left(OLD_RUNNER, "ROLLBACK_COMPLETE", {"project": "another-project"})
        self.left()
        p, said = self.tear()
        self.assertEqual(self.state_of(OLD_RUNNER), "ROLLBACK_COMPLETE", "the stack under the previous names is as it was")
        self.assert_started_and_the_other_kept(p, said, RUNNER, OLD_RUNNER, KEPT.format(name=OLD_RUNNER, state="ROLLBACK_COMPLETE", **self.OLD_KEPT),
                                               self.OLD_NETWORK)

    def test_b1020_an_unfinished_delete_under_the_first_names_leaves_a_stack_that_is_being_made_under_the_previous_names_its_kept_line(self) -> None:
        # the previous names: a stack of the runner's name that another deploy is making, without a tag, beside a stack of the stage that was left
        self.set_scenario(delete_unfinished=[RUNNER])
        self.seed(self.OLD_NETWORK)
        self.left(OLD_RUNNER, "CREATE_IN_PROGRESS")
        self.left()
        p, said = self.tear()
        self.assertEqual(self.state_of(OLD_RUNNER), "CREATE_IN_PROGRESS", "the stack under the previous names is as it was")
        self.assert_started_and_the_other_kept(p, said, RUNNER, OLD_RUNNER, KEPT.format(name=OLD_RUNNER, state="CREATE_IN_PROGRESS", **self.OLD_KEPT),
                                               self.OLD_NETWORK)

    def test_b1020_a_stack_that_the_read_held_under_the_first_names_leaves_a_refused_delete_under_the_previous_names_its_own_sentence(self) -> None:
        self.refuse_the_delete_of(OLD_RUNNER, on_call=[{"match": DELETE_PASS_READ, "armed_by": "deploy-lock", "stack_left": RUNNER,
                                                         "resources": LEFT_RESOURCE}])
        self.left(OLD_RUNNER)
        self.left()
        p, said = self.tear()
        self.assertIn(NOT_DELETED.format(name=RUNNER) + HELD_NOW.format(count=1), said,
                      "TRIGGER PRESENT: the read right before its delete held the stack of the first names")
        self.assertEqual(self.deletes(), [delete_call(OLD_RUNNER)], "TRIGGER PRESENT: the one delete call is the one that was refused, under the previous names")
        self.assertIn(LEFT.format(name=RUNNER) + ": " + WHY_HELD.format(count=1) + ". " + LOOK_FIRST, said, "the stack that holds a resource: look first")
        self.assertIn(self.refused_line(OLD_RUNNER), said, "the stack whose delete was refused: a teardown that meets it again shows it in a plan")
        self.assertEqual(said.count(LOOK_FIRST), 1, "the read held one stack, and one line says to look at it first")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_refused_delete_under_the_first_names_and_a_stack_that_the_read_held_under_the_previous_names_each_get_their_own_sentence(self) -> None:
        # the same two ends with the names exchanged: the stack under the previous names gets its resource at the read right before its delete,
        # the first read of what it holds after the look at the deploy lock of those names
        self.refuse_the_delete_of(RUNNER, on_call=[{"match": " ".join(count_read(OLD_RUNNER)[1:6]), "armed_by": self.OLD_LOCK, "stack_left": OLD_RUNNER,
                                                    "resources": LEFT_RESOURCE}])
        self.left(OLD_RUNNER)
        self.left()
        p, said = self.tear()
        self.assertIn(NOT_DELETED.format(name=OLD_RUNNER) + HELD_NOW.format(count=1), said,
                      "TRIGGER PRESENT: the read right before its delete held the stack of the previous names")
        self.assertEqual(self.deletes(), [delete_call()], "TRIGGER PRESENT: the one delete call is the one that was refused, under the first names")
        self.assertIn(self.refused_line(RUNNER), said)
        self.assertIn(LEFT.format(name=OLD_RUNNER) + ": " + WHY_HELD.format(count=1) + ". " + LOOK_FIRST, said)
        self.assertEqual(said.count(LOOK_FIRST), 1, "the read held one stack, and one line says to look at it first")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_that_the_read_held_under_the_first_names_leaves_a_kept_stack_under_the_previous_names_its_kept_line(self) -> None:
        # the previous names: a stack of the runner's name that another deploy is making, beside a stack of the stage that was left, so that
        # those names have a delete pass of their own after the pass that held the stack of the first names
        self.set_scenario(on_call=[{"match": DELETE_PASS_READ, "armed_by": "deploy-lock", "stack_left": RUNNER, "resources": LEFT_RESOURCE}])
        self.seed(self.OLD_NETWORK)
        self.left(OLD_RUNNER, "CREATE_IN_PROGRESS")
        self.left()
        p, said = self.tear()
        self.assertIn(NOT_DELETED.format(name=RUNNER) + HELD_NOW.format(count=1), said,
                      "TRIGGER PRESENT: the read right before its delete held the stack of the first names")
        self.assertEqual(self.deletes(), [delete_call(self.OLD_NETWORK)], "TRIGGER PRESENT: the previous names had a delete pass of their own")
        self.assertIn(LEFT.format(name=RUNNER) + ": " + WHY_HELD.format(count=1) + ". " + LOOK_FIRST, said)
        self.assertIn(KEPT.format(name=OLD_RUNNER, state="CREATE_IN_PROGRESS", **self.OLD_KEPT), said,
                      "the stack under the previous names was never read for what it holds, and its kept: line says that it was not touched")
        self.assertNotIn(f"LEFT: stack {OLD_RUNNER}", said, "nothing names the stack under the previous names as left")
        self.assertEqual(said.count(LOOK_FIRST), 1, "the read held one stack, and one line says to look at it first")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_refused_delete_under_the_first_names_and_an_unfinished_delete_under_the_previous_names_each_get_their_own_line(self) -> None:
        self.refuse_the_delete_of(RUNNER, delete_unfinished=[OLD_RUNNER])
        self.left(OLD_RUNNER)
        self.left()
        p, said = self.tear()
        self.assertEqual(self.deletes(), [delete_call(), delete_call(OLD_RUNNER)], "TRIGGER PRESENT: one delete call for each, the first refused, the second taken")
        self.assertEqual(self.state_of(OLD_RUNNER), "DELETE_IN_PROGRESS", "TRIGGER PRESENT: the delete under the previous names has not finished")
        self.assertIn(self.refused_line(RUNNER), said)
        self.assertIn(STARTED.format(name=OLD_RUNNER, state="DELETE_IN_PROGRESS"), said)
        self.assertEqual(said.count("its delete was started"), 1, "one stack's delete was started, and one line says so")
        for name in (RUNNER, OLD_RUNNER):
            self.assertNotIn(f"kept: stack {name}", said, "neither stack is named as kept")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_that_is_gone_under_the_first_names_leaves_a_stack_that_the_read_held_under_the_previous_names_its_reason(self) -> None:
        # the read right before a delete notes whether the stack was gone. The stack of the first names is gone at its read; the stack of the
        # previous names holds a resource at its read, the first read of what it holds after the look at the deploy lock of those names. The
        # note of the first read must not stand at the second: a stack that the read held is no stack that is gone
        self.set_scenario(on_call=[{"match": " ".join(count_read()[1:6]), "armed_by": "deploy-lock", "stack_gone": RUNNER},
                                   {"match": " ".join(count_read(OLD_RUNNER)[1:6]), "armed_by": self.OLD_LOCK, "stack_left": OLD_RUNNER,
                                    "resources": LEFT_RESOURCE}])
        self.left(OLD_RUNNER)
        self.left()
        p, said = self.tear()
        self.assertIn(NOT_DELETED.format(name=RUNNER) + GONE_NOW, said, "TRIGGER PRESENT: the stack of the first names was gone at the read right before its delete")
        self.assertIsNone(self.state_of(RUNNER), "TRIGGER PRESENT: it is gone")
        self.assertIn(NOT_DELETED.format(name=OLD_RUNNER) + HELD_NOW.format(count=1), said,
                      "TRIGGER PRESENT: the read right before its delete held the stack of the previous names")
        self.assertLess(said.index(NOT_DELETED.format(name=RUNNER)), said.index(NOT_DELETED.format(name=OLD_RUNNER)),
                        "TRIGGER PRESENT: the read that found a stack gone stands before the read that held a stack")
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.state_of(OLD_RUNNER), RIP, "the stack that holds a resource is as it was")
        self.assertIn(LEFT.format(name=OLD_RUNNER) + ": " + WHY_HELD.format(count=1) + ". " + LOOK_FIRST, said,
                      "the stack that the read held is named as left with what the read found, and the line says to look at it first")
        self.assertNotIn("again to see it in a plan", said, "a teardown that meets a stack that holds a resource again ends before its plan")
        self.assertNotIn(f"LEFT: stack {RUNNER} ", said, "the stack that is gone is not left")
        self.assertEqual(p.returncode, 8, self.out(p))


class HeldStackGetsNoDeleteCallCase(b1010.StageBase):
    """A stack that the read right before its delete held gets no delete call for the rest of the run: not the plain delete, and not the
    delete with retained resources that teardown makes for a stack of the stage that failed to delete a network resource. The confirmed plan
    names a stack of the stage that was left. At the read right before its delete call it holds a resource (the first read of what it holds
    after the look at the deploy lock), or that read is refused, so teardown leaves it. Then somebody else starts to delete the stack, and that
    delete fails: at the next list of stacks, which is the one of the step that retains what a stack failed to delete, the stack stands in
    DELETE_FAILED with a resource that failed. Teardown held it, so it reads nothing more of it, retains nothing of it and deletes it with
    no call; the result lists it as left with what the read found, and the exit code is 8."""

    SECURITY = b1010.SECURITY
    AT_THE_READ = " ".join(b1010.read_call(b1010.SECURITY)[1:6])
    INCOMPLETE = r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct: see the lines above$"

    def tear_down(self, *events: dict):
        self.set_scenario(on_call=list(events))
        self.seed(self.SECURITY)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(b1010.TEARDOWN_PLAN_BARE.format(name=self.SECURITY), said, "TRIGGER PRESENT: the confirmed plan named the stack: it held nothing then")
        self.assertEqual(self.count_reads(), [b1010.read_call(self.SECURITY)] * 2,
                         "TRIGGER PRESENT: the read at the plan and the one read right before the delete, and no read of a count after it")
        return p, said

    def held_then_failed(self, resources: list, tags=None, **scenario):
        """The stack holds a queue at the read right before its delete; at the next list of stacks it stands in DELETE_FAILED, shows `tags`,
        holds `resources` and failed to delete each of them."""
        if scenario:
            self.set_scenario(**scenario)
        p, said = self.tear_down({"match": self.AT_THE_READ, "armed_by": "deploy-lock", "stack_left": self.SECURITY, "resources": b1010.LEFT_QUEUE},
                                 {"match": "cloudformation list-stacks", "after_event": 0, "stack_left": self.SECURITY, "status": "DELETE_FAILED",
                                  "tags": tags, "resources": resources, "failed": failed_rows(resources)})
        self.assertIn(NOT_DELETED.format(name=self.SECURITY) + HELD_NOW.format(count=1), said, "TRIGGER PRESENT: the read right before its delete held the stack")
        return p, said

    def assert_no_call_and_left(self, p, said: str, resources: list, why: str) -> None:
        stack = self.world()["stacks"].get(self.SECURITY) or {}
        self.assertEqual((stack.get("status"), stack.get("failed")), ("DELETE_FAILED", failed_rows(resources)),
                         "TRIGGER PRESENT: the stack stands in DELETE_FAILED with what it failed to delete, as somebody else's delete left it")
        self.assertEqual([c for c in self.later("cloudformation", "delete-stack") if self.SECURITY in c], [],
                         "no delete call names the stack that the read held, with or without resources to retain")
        self.assertEqual([c for c in self.later("cloudformation", "list-stack-resources") if self.SECURITY in c and "length(StackResourceSummaries)" not in c
                          and "DELETE_FAILED" in " ".join(c)], [], "what it failed to delete is not read: nothing of it is to be retained")
        self.assertNotRegex(p.stdout, r"(?m)^\s*(NOT )?RETAINED ", "nothing of it is retained, and no line says that something is or is not")
        self.assertNotIn("TEARDOWN-INVENTORY RETAINED", said, "the run does not end as a teardown that retained something")
        self.assertNotIn(f"ok stack {self.SECURITY} deleted", said)
        self.assertNotIn(f"kept: stack {self.SECURITY}", said, "a stack of the plan that teardown did not delete is not named as kept")
        self.assertIn(f"stack {self.SECURITY} (DELETE_FAILED): {why}", said, "the result lists the stack as left, with what the read found")
        self.assertRegex(p.stdout, self.INCOMPLETE)
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_held_stack_that_then_failed_to_delete_a_subnet_gets_no_delete_call(self) -> None:
        p, said = self.held_then_failed(LEFT_SUBNET)
        self.assertEqual(self.world()["stacks"][self.SECURITY]["tags"], {}, "TRIGGER PRESENT: it shows no tag")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertIn("STACKS LEFT: 1 stack(s) of stage direct could not be deleted:", said)
        self.assert_no_call_and_left(p, said, LEFT_SUBNET, WHY_HELD.format(count=1))

    def test_b1020_beside_a_deployed_stage_the_other_stacks_go_and_the_held_stack_that_failed_to_delete_a_subnet_gets_no_delete_call(self) -> None:
        p, said = self.held_then_failed(LEFT_SUBNET, stage_deployed=True, bootstrap_present=True)
        deleted = [c[c.index("--stack-name") + 1] for c in self.later("cloudformation", "delete-stack")]
        self.assertEqual(deleted, ["hamh-direct-control", "hamh-direct-data", b1010.NETWORK], "the stacks of the stage are deleted, each with one plain call")
        self.assert_no_call_and_left(p, said, LEFT_SUBNET, WHY_HELD.format(count=1))

    def test_b1020_a_held_stack_that_then_shows_another_s_tag_and_failed_to_delete_a_security_group_gets_no_delete_call(self) -> None:
        p, said = self.held_then_failed(LEFT_GROUP, tags={"owner": "somebody-else"})
        self.assertEqual(self.world()["stacks"][self.SECURITY]["tags"], {"owner": "somebody-else"}, "TRIGGER PRESENT: it shows another's tag")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assert_no_call_and_left(p, said, LEFT_GROUP, WHY_HELD.format(count=1))

    def test_b1020_a_held_stack_that_then_shows_the_stage_s_tags_and_failed_to_delete_a_subnet_gets_no_delete_call(self) -> None:
        # with the stage's two tags the stack is the stage's at every read; teardown held it all the same, so it stays held
        p, said = self.held_then_failed(LEFT_SUBNET, tags=dict(setup_fake_aws.PROJECT_TAGS))
        self.assertEqual(self.world()["stacks"][self.SECURITY]["tags"], setup_fake_aws.PROJECT_TAGS, "TRIGGER PRESENT: it shows the stage's tags")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assert_no_call_and_left(p, said, LEFT_SUBNET, WHY_HELD.format(count=1))

    def test_b1020_a_held_stack_that_then_failed_to_delete_a_queue_gets_no_line_about_what_it_failed_to_delete(self) -> None:
        # a queue is no network resource, so teardown never retained it; for a stack that it held it does not read or name it either
        p, said = self.held_then_failed(b1010.LEFT_QUEUE)
        self.assertNotIn("failed to delete and is not a network resource", said)
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assert_no_call_and_left(p, said, b1010.LEFT_QUEUE, WHY_HELD.format(count=1))

    def test_b1020_a_stack_whose_count_could_not_be_read_and_that_then_failed_to_delete_a_subnet_gets_no_delete_call(self) -> None:
        # the first read of what the stack holds, before the plan, answers 0; every later one is refused. A refused call fires no event of the
        # stand-in, so the first event stands at the delete pass's list of the stack's resources (the first after the look at the deploy lock)
        # and leaves the stack as the plan saw it; the stack stands in DELETE_FAILED at the first list of stacks behind it
        self.set_scenario(faults=[{"match": self.AT_THE_READ, "exit": 254, "stderr": DENIED, "after": 1}])
        p, said = self.tear_down({"match": f"list-stack-resources --stack-name {self.SECURITY} --query StackResourceSummaries[?ResourceStatus!=",
                                  "armed_by": "deploy-lock", "stack_left": self.SECURITY},
                                 {"match": "cloudformation list-stacks", "after_event": 0, "stack_left": self.SECURITY, "status": "DELETE_FAILED",
                                  "resources": LEFT_SUBNET, "failed": failed_rows(LEFT_SUBNET)})
        self.assertIn(NOT_DELETED.format(name=self.SECURITY) + UNREAD_NOW.format(why=DENIED), said,
                      "TRIGGER PRESENT: the read right before its delete was refused, so teardown left the stack")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assert_no_call_and_left(p, said, LEFT_SUBNET, WHY_UNREAD)


# `td_left_still_empty` alone, the read that stands right before a delete call: the count read answers ANSWER, or is refused with REFUSED
STILL_EMPTY_SNIPPET = r"""
warn() { printf 'WARN %s\n' "$*"; }
log_line() { :; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_ERR=""
  AWS_RC=0
  if [ -n "$REFUSED" ]; then AWS_OUT=""; AWS_ERR=$REFUSED; AWS_RC=254; return 254; fi
  AWS_OUT=$ANSWER
  return 0
}
STAGE=direct
td_use_generation current
TD_WARNED_SEEN=""
if td_left_still_empty "$NAME"; then printf 'EMPTY\n'; elif [ "${TD_LEFT_GONE:-0}" = 1 ]; then printf 'GONE[%s]\n' "$TD_LEFT_FOUND"; else printf 'FOUND[%s]\n' "$TD_LEFT_FOUND"; fi
"""
# the service's answer to a read of the resources of a stack that does not exist
NO_SUCH_STACK = "An error occurred (ValidationError) when calling the ListStackResources operation: Stack with id {name} does not exist"
# refusals that hold the words and are not that answer: another error code, the words in the middle of the sentence, and a failure without a code
NOT_THAT_ANSWER = ("An error occurred (AccessDenied) when calling the ListStackResources operation: the role you named does not exist",
                   "An error occurred (ValidationError) when calling the ListStackResources operation: Stack with id {name} does not exist in this Region yet",
                   "Could not connect to the endpoint URL: the host does not exist")


class StillEmptyCase(HelperCase):
    """`td_left_still_empty` at the level of the helper, with the answers that the stand-in account does not give: only the whole answer 0 lets the
    delete go on. A count above 0, an answer that is not one count and a read that is refused keep the stack, each with one warning that says what
    was found and with the reason that the result gives for the stack."""

    FILES = ("lib", "json", "accounts", "state", "client", "runner", "preflight", "full", "status", "teardown")
    NAMES = (RUNNER, "hamh-direct-security")

    def read(self, name: str, answer: str = "0", refused: str = "") -> tuple:
        p = self.sh(STILL_EMPTY_SNIPPET, *self.FILES, NAME=name, ANSWER=answer, REFUSED=refused)
        self.assertEqual((p.returncode, p.stderr), (0, ""), p.stdout + p.stderr)
        lines = p.stdout.splitlines()
        self.assertEqual([line for line in lines if line.startswith("CALL ")], ["CALL " + " ".join(count_read(name))], "one read, of the count of this stack")
        return lines[-1], [line[len("WARN "):] for line in lines if line.startswith("WARN ")]

    def test_b1020_only_the_whole_answer_0_lets_the_delete_go_on(self) -> None:
        for name in self.NAMES:
            with self.subTest(name=name):
                self.assertEqual(self.read(name), ("EMPTY", []), "a stack that holds nothing gets no warning")

    def test_b1020_a_count_above_0_keeps_the_stack_and_names_the_count(self) -> None:
        for name in self.NAMES:
            for count in ("1", "12"):
                with self.subTest(name=name, count=count):
                    last, warned = self.read(name, answer=count)
                    self.assertEqual(last, "FOUND[" + WHY_HELD.format(count=count) + "]")
                    self.assertEqual(warned, [NOT_DELETED.format(name=name) + HELD_NOW.format(count=count)])

    def test_b1020_an_answer_that_is_not_one_count_keeps_the_stack(self) -> None:
        for name in self.NAMES:
            for answer, shown in (("", "nothing"), ("None", "None"), ("0\n0", "0 0"), ("00", "00"), ("-1", "-1"), ("0 ", "0 "), ("a queue", "a queue")):
                with self.subTest(name=name, answer=answer):
                    last, warned = self.read(name, answer=answer)
                    self.assertEqual(last, "FOUND[" + WHY_UNREAD + "]")
                    self.assertEqual(warned, [NOT_DELETED.format(name=name) + UNCLEAR_NOW.format(shown=shown)])

    def test_b1020_a_read_that_is_refused_keeps_the_stack_and_says_the_service_s_words(self) -> None:
        for name in self.NAMES:
            with self.subTest(name=name):
                last, warned = self.read(name, refused=DENIED)
                self.assertEqual(last, "FOUND[" + WHY_UNREAD + "]")
                self.assertEqual(warned, [NOT_DELETED.format(name=name) + UNREAD_NOW.format(why=DENIED)])

    def test_b1020_a_read_that_says_the_stack_does_not_exist_finds_it_gone_and_does_not_say_that_it_could_not_be_read(self) -> None:
        for name in self.NAMES:
            with self.subTest(name=name):
                last, warned = self.read(name, refused=NO_SUCH_STACK.format(name=name))
                self.assertEqual(last, "GONE[]", "the stack is gone, and no reason is noted: nothing is left of it")
                self.assertEqual(warned, [NOT_DELETED.format(name=name) + GONE_NOW], "one warning, which says that the stack no longer exists")

    def test_b1020_only_the_service_s_answer_for_a_stack_that_does_not_exist_is_read_as_gone(self) -> None:
        for name in self.NAMES:
            for refused in NOT_THAT_ANSWER:
                refused = refused.format(name=name)
                with self.subTest(name=name, refused=refused):
                    last, warned = self.read(name, refused=refused)
                    self.assertEqual(last, "FOUND[" + WHY_UNREAD + "]", "a read that failed for another reason keeps the stack")
                    self.assertEqual(warned, [NOT_DELETED.format(name=name) + UNREAD_NOW.format(why=refused)])


class LockRuleCase(RunnerBase):
    """The look at the deploy lock stands in front of this delete as in front of every delete of teardown. A setup deploys the runner stack only
    under the lock, and its deploy passes through this state between its two steps. So while a setup holds the lock, a stack in this state can be
    the one that setup is making: teardown reads what it holds, then ends with exit 7 before its plan, and nothing is deleted."""

    def test_b1020_while_a_setup_holds_the_deploy_lock_teardown_ends_with_exit_7_and_deletes_nothing(self) -> None:
        self.seed_lock(token="9a" * 16, holder="other-host:5", identity="x", route="runner", started=fake_now(), commit="0" * 40, inputs="0" * 64, build="")
        lock = self.lock()
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(self.count_reads(), [count_read()], "TRIGGER PRESENT: teardown met the stack and read what it holds")
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("a setup holds the deploy lock of stage direct and is about to start its build", said)
        self.assertNotIn("The plan covers the generation", said, "the run ended before its plan")
        self.assertNotIn(PLAN.format(name=RUNNER), said)
        self.assertEqual(self.deletes(), [], "no delete call is made")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assert_as_it_was()
        self.assertEqual(self.lock(), lock, "the lock of the other setup is as it was")


class RunnerUnchangedCase(RunnerBase):
    """A runner with its bucket is removed as before: its bucket is emptied, the stack is deleted with the calls it had, and neither its state nor
    the count of its resources is read."""

    QUERIES = {"Stacks[0].Outputs[].[OutputKey,OutputValue]", "Stacks[0].Tags[].[Key,Value]", "Stacks[0].Parameters[?ParameterKey=='AuthorityExpires'].ParameterValue"}

    def installed(self) -> None:
        w = self.open_world()
        w.make_runner()
        w.save()
        self.mark = len(self.calls())

    def assert_removed_as_before(self, p) -> None:
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("Removing the runner", said)
        self.assertIn("ok runner removed", said)
        self.assertIn(f"stack {RUNNER} and its bucket {BUCKET} (the runner, deleted first", said)
        self.assertNotIn(RIP, said)
        self.assertEqual([c for c in self.deletes() if RUNNER in c], [delete_call()], "one delete call for the runner stack")
        self.assertIsNone(self.state_of(RUNNER), "the runner stack is gone")
        described = [c for c in self.later("cloudformation", "describe-stacks") if RUNNER in c]
        self.assertEqual({c[c.index("--query") + 1] for c in described}, self.QUERIES, "the runner stack is described with the three reads it had")
        self.assertNotIn(state_read(), described, "the state of a runner with its bucket is not read")
        self.assertEqual(self.count_reads(), [], "and neither is the count of its resources")
        self.assertNotEqual(self.bucket_calls(), [], "the runner's bucket is emptied")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")

    def test_b1020_a_runner_with_its_bucket_is_removed_as_before(self) -> None:
        self.installed()
        self.assert_removed_as_before(self.run_full(*self.TEAR))

    def test_b1020_a_runner_beside_a_deployed_stage_goes_first_as_before(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        self.installed()
        p = self.run_full(*self.TEAR)
        self.assert_removed_as_before(p)
        deleted = [c[c.index("--stack-name") + 1] for c in self.deletes()]
        self.assertEqual(deleted, [RUNNER, "hamh-direct-control", "hamh-direct-data", "hamh-direct-network"])


# `td_read_runner` with a stand-in for setup's call function: every call is printed; the read of the outputs answers OUTPUTS (or says that the stack
# does not exist, with GONE), the read of the tags answers TAGS and the read of the state answers STATE, or is refused with REFUSED.
RUNNER_READ_SNIPPET = r"""
say() { printf '%s\n' "$*"; }
warn() { printf 'WARN %s\n' "$*"; }
log_line() { :; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_ERR=""
  AWS_RC=0
  case "$*" in
    *"--query Stacks[0].Outputs"*)
      if [ -n "$GONE" ]; then
        AWS_OUT=""; AWS_RC=254
        AWS_ERR="An error occurred (ValidationError) when calling the DescribeStacks operation: Stack with id $SETUP_RUNNER_STACK does not exist"
        return 254
      fi
      AWS_OUT=$OUTPUTS ;;
    *"--query Stacks[0].Tags"*) AWS_OUT=$TAGS ;;
    *"--query Stacks[0].StackStatus"*)
      if [ -n "$REFUSED" ]; then AWS_OUT=""; AWS_ERR=$REFUSED; AWS_RC=254; return 254; fi
      AWS_OUT=$STATE ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
STAGE=direct
ACCOUNT=$B1020_ACCOUNT
REGION=$B1020_REGION
td_use_generation "$B1020_GEN"
TD_UNREAD_RUN=""
td_read_runner
if [ -n "${AGAIN-}" ]; then
  # a second read in the same shell, as teardown reads again for its delete pass and for its result: the tags answer TAGS_AGAIN this time
  TAGS=$TAGS_AGAIN
  td_read_runner
fi
printf 'EXISTS[%s] OTHER[%s] BARE[%s] STATE[%s]\n' "$RN_EXISTS" "$TD_RUNNER_OTHER" "${TD_RUNNER_BARE-unset}" "${TD_RUNNER_STATE-unset}"
if td_found; then printf 'FOUND[1]\n'; else printf 'FOUND[0]\n'; fi
printf 'KEPT-BEGIN\n'
td_say_not_touched
printf 'KEPT-END\n'
"""

# `td_busy` with the same stand-in: no stack of the stage, the stack of the runner's name taken without a tag (TD_RUNNER_BARE), the read of what it
# holds answers ANSWER or is refused with REFUSED, and the deploy lock reads as free.
RUNNER_BUSY_SNIPPET = r"""
say() { printf '%s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_ERR=""
  AWS_RC=0
  case "$1 $2" in
    "cloudformation list-stack-resources")
      if [ -n "$REFUSED" ]; then AWS_OUT=""; AWS_ERR=$REFUSED; AWS_RC=254; return 254; fi
      AWS_OUT=$ANSWER ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
rn_lock_build_line() { printf 'LOCK-READ\n'; RN_LOCK_LINE=""; RN_LOCK_TEXT=""; return 0; }
STAGE=direct
ACCOUNT=$B1020_ACCOUNT
REGION=$B1020_REGION
td_use_generation current
TD_STACKS=$STACKS
TD_RUNNER_BARE=$BARE
td_busy
printf 'LEFT-EMPTY[%s]\n' "$TD_LEFT_EMPTY"
printf 'WENT-ON\n'
"""

# `td_plan` and the dry-run lines with the stack of the runner's name on teardown's lists; only the head sentence, the lines that name a stack and
# the dry-run lines are printed.
RUNNER_PLAN_SNIPPET = r"""
say() { printf '%s\n' "$*"; }
warn() { printf 'WARN %s\n' "$*"; }
would() { printf 'would %s\n' "$*"; }
STAGE=direct
ACCOUNT=$B1020_ACCOUNT
REGION=$B1020_REGION
td_use_generation current
TD_STACKS=$STACKS
TD_LEFT_EMPTY=$EMPTY
TD_LEFT_BARE=$STAGE_BARE
TD_RUNNER_BARE=$BARE
td_plan | grep -E '^ +(stack |The stage.s resources)'
td_would_gen
"""

# `td_plan_freeze` with the stack of the runner's name on teardown's lists: what the frozen plan holds about it (the slot plan-runner-left, which
# the delete pass reads before it deletes)
RUNNER_FREEZE_SNIPPET = r"""
STAGE=direct
td_use_generation current
TD_PLAN_STACKS=""; TD_PLAN_LOGS=""; TD_PLAN_PARAMS=""; TD_PLAN_VPCS=""; TD_PLAN_BUCKETS=""
RN_EXISTS=0
TD_LEFT_EMPTY=$EMPTY
TD_RUNNER_BARE=$BARE
td_plan_freeze
printf 'SLOT['
td_slot_get plan-runner-left | tr -d '\n'
printf ']\n'
"""


class RunnerReadCase(HelperCase):
    """`td_read_runner` at the level of the helper: which stack of the runner's exact name is a runner (RN_EXISTS), which is setup's own stack that
    was left (TD_RUNNER_BARE) and which is kept (TD_RUNNER_OTHER), with the state that the `kept:` line names. It plays the answers that the
    stand-in account does not give: the word the AWS CLI prints for no value, and a read that is refused."""

    FILES = ("lib", "json", "accounts", "state", "client", "runner", "preflight", "full", "status", "teardown")
    OURS = f"project\t{PROJECT}\nmanaged-by\tsetup.sh"

    def read(self, state: str = RIP, tags: str = "", outputs: str = "None", refused: str = "", gone: str = "", gen: str = "current", again=None) -> dict:
        more = {} if again is None else {"AGAIN": "1", "TAGS_AGAIN": again}
        p = self.sh(RUNNER_READ_SNIPPET, *self.FILES, STATE=state, TAGS=tags, OUTPUTS=outputs, REFUSED=refused, GONE=gone, B1020_GEN=gen,
                    B1020_ACCOUNT=self.ACCOUNT, B1020_REGION=self.REGION, **more)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertEqual(p.stderr, "", "the read uses no variable that is not set")
        out = p.stdout
        flags = out.split("EXISTS[", 1)[1].splitlines()[0]
        exists, other, bare, shown = (part.split("]", 1)[0] for part in ("EXISTS[" + flags).split("[")[1:])
        kept = [line for line in out.split("KEPT-BEGIN\n", 1)[1].split("KEPT-END", 1)[0].splitlines() if line]
        calls = [line[len("CALL "):] for line in out.splitlines() if line.startswith("CALL ")]
        return {"exists": exists, "other": other, "bare": bare, "state": shown, "kept": kept, "calls": calls, "found": "FOUND[1]" in out}

    def name(self, gen: str = "current") -> str:
        return RUNNER if gen == "current" else OLD_RUNNER

    def calls_of(self, *queries: str, gen: str = "current") -> list:
        return [f"cloudformation describe-stacks --stack-name {self.name(gen)} --query {q} --output text" for q in queries]

    THREE = ("Stacks[0].Outputs[].[OutputKey,OutputValue]", "Stacks[0].Tags[].[Key,Value]", "Stacks[0].StackStatus")

    def test_b1020_the_stack_in_review_that_shows_no_tag_is_setup_s_own_stack_that_was_left(self) -> None:
        # the answer of the tag read: nothing, a line break, and the word the AWS CLI prints for no value; the outputs: that word, and nothing
        for tags in ("", "\n", "None"):
            for outputs in ("None", ""):
                with self.subTest(tags=tags, outputs=outputs):
                    got = self.read(tags=tags, outputs=outputs)
                    self.assertEqual((got["exists"], got["other"], got["bare"], got["state"]), ("0", "0", "1", RIP))
                    self.assertEqual(got["kept"], [], "a stack that teardown takes is not named as kept")
                    self.assertTrue(got["found"], "teardown has something to plan")
                    self.assertEqual(got["calls"], self.calls_of(*self.THREE), "the outputs, the tags and the state: three reads, by the exact name")

    def test_b1020_a_tag_row_of_any_key_keeps_the_stack(self) -> None:
        for tags in ("owner\tsomebody-else", f"project\t{PROJECT}", "managed-by\tsetup.sh", self.OURS, "aws:cloudformation:stack-name\tsomething", "None\tNone"):
            with self.subTest(tags=tags):
                got = self.read(tags=tags)
                self.assertEqual((got["exists"], got["other"], got["bare"], got["state"]), ("0", "1", "0", RIP))
                self.assertEqual(got["kept"], [KEPT.format(name=RUNNER, state=RIP, project=PROJECT, bucket=f"hamh-setup-{self.ACCOUNT}-{self.REGION}")])
                self.assertFalse(got["found"], "a stack that is kept is nothing to plan")

    def test_b1020_only_the_state_review_in_progress_is_taken_without_a_tag(self) -> None:
        for state in ("CREATE_COMPLETE", "CREATE_IN_PROGRESS", "ROLLBACK_COMPLETE", "CREATE_FAILED", "DELETE_FAILED", "DELETE_IN_PROGRESS",
                      "UPDATE_ROLLBACK_IN_PROGRESS", "REVIEW_IN_PROGRESS_2", "IN_REVIEW_IN_PROGRESS", "review_in_progress"):
            with self.subTest(state=state):
                got = self.read(state=state)
                self.assertEqual((got["exists"], got["other"], got["bare"], got["state"]), ("0", "1", "0", state))
                self.assertEqual(got["kept"], [KEPT.format(name=RUNNER, state=state, project=PROJECT, bucket=f"hamh-setup-{self.ACCOUNT}-{self.REGION}")])

    def test_b1020_a_state_that_cannot_be_read_never_makes_the_stack_setup_s_own(self) -> None:
        got = self.read(refused=STATE_DENIED)
        self.assertEqual((got["exists"], got["other"], got["bare"], got["state"]), ("0", "1", "0", ""))
        self.assertEqual(got["kept"], [KEPT_UNREAD.format(name=RUNNER, project=PROJECT, bucket=f"hamh-setup-{self.ACCOUNT}-{self.REGION}")])
        self.assertFalse(got["found"])

    def test_b1020_a_runner_with_its_bucket_is_read_as_before_and_its_state_is_not_read(self) -> None:
        bucket = f"hamh-setup-{self.ACCOUNT}-{self.REGION}"
        got = self.read(state="CREATE_COMPLETE", tags=self.OURS, outputs=f"SetupBucket\t{bucket}\nBuildProject\thamh-setup-runner-build")
        self.assertEqual((got["exists"], got["other"], got["bare"], got["state"]), ("1", "0", "0", ""))
        self.assertEqual(got["kept"], [])
        self.assertEqual([c for c in got["calls"] if "StackStatus" in c], [], "the state of a runner with its bucket is not read")
        self.assertEqual(got["calls"][:2], self.calls_of(*self.THREE[:2]))

    def test_b1020_no_stack_of_the_name_means_one_read_and_nothing_said(self) -> None:
        got = self.read(gone="1")
        self.assertEqual((got["exists"], got["other"], got["bare"], got["state"], got["kept"]), ("0", "0", "0", "", []))
        self.assertEqual(got["calls"], self.calls_of(self.THREE[0]))
        self.assertFalse(got["found"])

    def test_b1020_each_read_starts_anew(self) -> None:
        # read without a tag, then read again with a tag: the stack is kept and no longer taken
        got = self.read(again="owner\tsomebody-else")
        self.assertEqual((got["other"], got["bare"]), ("1", "0"))
        # read with a tag, then read again without one: the stack is taken and no longer kept
        got = self.read(tags="owner\tsomebody-else", again="")
        self.assertEqual((got["other"], got["bare"], got["kept"]), ("0", "1", []))

    def test_b1020_under_the_previous_names_the_runner_stack_of_those_names_is_read_the_same_way(self) -> None:
        got = self.read(gen="legacy")
        self.assertEqual((got["exists"], got["other"], got["bare"], got["state"]), ("0", "0", "1", RIP))
        self.assertEqual(got["calls"], self.calls_of(*self.THREE, gen="legacy"), "every read names the runner stack of the generation in use")


class RunnerBusyCase(HelperCase):
    """`td_busy` at the level of the helper, for the stack of the runner's name that was taken without a tag: the one read of what it holds, with
    the two ends of every stack in this state. Only the whole answer 0 lets teardown go on; the look at the deploy lock follows it."""

    FILES = RunnerReadCase.FILES

    def busy(self, answer: str = "0", refused: str = "", bare: str = "1", stacks: str = "") -> subprocess.CompletedProcess:
        return self.sh(RUNNER_BUSY_SNIPPET, *self.FILES, ANSWER=answer, REFUSED=refused, BARE=bare, STACKS=stacks, B1020_ACCOUNT=self.ACCOUNT,
                       B1020_REGION=self.REGION)

    def reads(self, p) -> list:
        return [line[len("CALL "):] for line in p.stdout.splitlines() if line.startswith("CALL cloudformation list-stack-resources")]

    ONE_READ = [f"cloudformation list-stack-resources --stack-name {RUNNER} --query length(StackResourceSummaries) --output text"]

    def test_b1020_the_whole_answer_0_lets_teardown_go_on_and_names_the_stack_as_empty(self) -> None:
        p = self.busy()
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn(f"LEFT-EMPTY[ {RUNNER}]", p.stdout)
        self.assertIn("WENT-ON", p.stdout)
        self.assertEqual(self.reads(p), self.ONE_READ)
        self.assertLess(p.stdout.index("CALL cloudformation list-stack-resources"), p.stdout.index("LOCK-READ"), "the deploy lock is looked at after the read")
        self.assertEqual([line for line in p.stdout.splitlines() if "delete-stack" in line], [], "td_busy itself deletes nothing")

    def test_b1020_a_stack_that_was_not_taken_is_not_read(self) -> None:
        p = self.busy(bare="0")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn("LEFT-EMPTY[]", p.stdout)
        self.assertEqual(self.reads(p), [])

    def test_b1020_it_is_read_after_the_stacks_of_the_stage(self) -> None:
        p = self.busy(stacks="hamh-direct-data\tCREATE_COMPLETE\nhamh-direct-network\tREVIEW_IN_PROGRESS\n")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn(f"LEFT-EMPTY[ hamh-direct-network {RUNNER}]", p.stdout)
        self.assertEqual(len(self.reads(p)), 2, "each stack in this state is read once")

    def test_b1020_every_other_answer_ends_teardown_there(self) -> None:
        for answer, code, words in (("2", 7, f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: 2)"),
                                    ("0\n0", 1, f"could not read what the stack {RUNNER} holds (it is REVIEW_IN_PROGRESS): the count of its resources"),
                                    ("", 1, "the answer is not one number (the answer: nothing)"), ("None", 1, "the answer is not one number (the answer: None)"),
                                    ("00", 1, "the answer is not one number (the answer: 00)")):
            with self.subTest(answer=answer):
                p = self.busy(answer=answer)
                said = " ".join((p.stdout + p.stderr).split())
                self.assertEqual(p.returncode, code, p.stdout + p.stderr)
                self.assertIn(words, said)
                self.assertNotIn("WENT-ON", p.stdout)
                self.assertNotIn("LOCK-READ", p.stdout, "the run ended at the read")
                self.assertEqual(self.reads(p), self.ONE_READ)
        p = self.busy(refused=DENIED)
        self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
        self.assertIn(f"could not read what the stack {RUNNER} holds (it is REVIEW_IN_PROGRESS): {DENIED}", " ".join((p.stdout + p.stderr).split()))
        self.assertNotIn("WENT-ON", p.stdout)


class RunnerPlanCase(HelperCase):
    """The lines of teardown's plan and of its dry run for the runner stack that was left."""

    FILES = RunnerReadCase.FILES

    def plan(self, stacks: str = "", empty: str = "", stage_bare: str = "", bare: str = "0") -> list:
        p = self.sh(RUNNER_PLAN_SNIPPET, *self.FILES, STACKS=stacks, EMPTY=empty, STAGE_BARE=stage_bare, BARE=bare, B1020_ACCOUNT=self.ACCOUNT,
                    B1020_REGION=self.REGION)
        self.assertEqual(p.stderr, "", "the plan reads no variable that is not set")
        return [" ".join(line.split()) for line in p.stdout.splitlines()]

    def test_b1020_the_plan_names_the_runner_stack_that_was_left(self) -> None:
        lines = self.plan(empty=f" {RUNNER}", bare="1")
        self.assertEqual(lines[1:], [PLAN.format(name=RUNNER), WOULD.format(name=RUNNER)])

    def test_b1020_a_stack_that_was_not_read_as_empty_is_not_in_the_plan(self) -> None:
        # only the read of td_busy puts the stack's name on the list of empty stacks: without it neither the plan nor the dry run names the stack
        self.assertEqual(self.plan(empty="", bare="1")[1:], [])
        self.assertEqual(self.plan(empty=" hamh-direct-network", bare="1")[1:], [])
        self.assertEqual(self.plan(empty=f" {RUNNER}", bare="0")[1:], [], "and a name on that list alone is no stack that was taken")

    def test_b1020_the_frozen_plan_names_the_stack_only_when_it_was_taken_and_read_as_empty(self) -> None:
        for empty, bare, slot in ((f" {RUNNER}", "1", "1"), ("", "1", "0"), (" hamh-direct-network", "1", "0"), (f" {RUNNER}", "0", "0"), ("", "0", "0")):
            with self.subTest(empty=empty, bare=bare):
                p = self.sh(RUNNER_FREEZE_SNIPPET, *self.FILES, EMPTY=empty, BARE=bare)
                self.assertEqual((p.returncode, p.stderr), (0, ""), p.stdout + p.stderr)
                self.assertEqual(p.stdout.strip(), f"SLOT[{slot}]", "the delete pass deletes only a stack whose slot is 1")


class PlanHeadCase(HelperCase):
    """A small point that rides with this item: the head sentence of teardown's plan says which stacks are the stage's by their tags. A stack that an
    interrupted deploy left shows no tag, so when the plan holds a line of such a stack, of the stage or the runner's, the sentence names those
    stacks too. A plan without such a line keeps the sentence it had. Here `td_plan` runs at the level of the helper; `PlanHeadRunCase` runs teardown."""

    FILES = RunnerReadCase.FILES
    STAGE_ROWS = "hamh-direct-data\tCREATE_COMPLETE\nhamh-direct-network\tREVIEW_IN_PROGRESS\n"

    def plan(self, stacks: str = "", empty: str = "", stage_bare: str = "", bare: str = "0") -> list:
        p = self.sh(RUNNER_PLAN_SNIPPET, *self.FILES, STACKS=stacks, EMPTY=empty, STAGE_BARE=stage_bare, BARE=bare, B1020_ACCOUNT=self.ACCOUNT,
                    B1020_REGION=self.REGION)
        self.assertEqual(p.stderr, "", "the plan reads no variable that is not set")
        return [" ".join(line.split()) for line in p.stdout.splitlines()]

    def test_b1020_the_head_sentence_names_the_stacks_that_show_no_tag_only_when_the_plan_holds_one(self) -> None:
        settled = "stack hamh-direct-data (CREATE_COMPLETE)"
        tagged = b1010.TEARDOWN_PLAN.format(name="hamh-direct-network")
        untagged = b1010.TEARDOWN_PLAN_BARE.format(name="hamh-direct-network")
        # every stack of the plan carries the stage's tags: the sentence is the one it was
        self.assertEqual(self.plan(stacks=self.STAGE_ROWS, empty=" hamh-direct-network")[:3], [HEAD, settled, tagged])
        # a stack of the stage that shows no tag
        self.assertEqual(self.plan(stacks=self.STAGE_ROWS, empty=" hamh-direct-network", stage_bare=" hamh-direct-network")[:3], [HEAD_BARE, settled, untagged])
        # the runner stack that was left, beside a stage whose stacks carry the tags
        lines = self.plan(stacks=self.STAGE_ROWS, empty=f" hamh-direct-network {RUNNER}", bare="1")
        self.assertEqual(lines[:4], [HEAD_BARE, settled, tagged, PLAN.format(name=RUNNER)])
        # nothing of the kind: no stack line and the sentence as it was
        self.assertEqual(self.plan()[:1], [HEAD])


class PlanHeadRunCase(RunnerBase):
    """The head sentence of the plan in a dry run of teardown: with the runner stack that was left, with a stack of the stage that shows no tag, and
    on a deployed stage whose stacks all carry the tags."""

    def test_b1020_a_teardown_of_a_left_runner_stack_says_the_sentence_with_the_clause(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        self.left()
        p = self.run_full(*self.DRY)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(HEAD_BARE, self.flat_all(p), "the head of the plan says that a stack below shows no tag")
        self.assertIn(PLAN.format(name=RUNNER), self.flat_all(p))

    def test_b1020_a_teardown_of_a_stage_stack_that_shows_no_tag_says_it_too(self) -> None:
        self.seed(b1010.NETWORK)
        p = self.run_full(*self.DRY)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(HEAD_BARE, self.flat_all(p))
        self.assertIn(b1010.TEARDOWN_PLAN_BARE.format(name=b1010.NETWORK), self.flat_all(p))

    def test_b1020_a_teardown_of_a_deployed_stage_keeps_the_sentence_it_had(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        p = self.run_full(*self.DRY)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(HEAD, self.flat_all(p))
        self.assertNotIn("show no tag", self.flat_all(p))


class StandInRunnerCase(RunnerBase):
    """What the stand-in AWS CLI plays for these cases: a stack of the runner's name that was left has no bucket and no key, so a delete call for it
    removes the stack and nothing else; and a scenario can make such a stack appear while a run goes on."""

    def aws(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run([str(self.stub / "aws"), "--region", self.REGION, *args], capture_output=True, text=True, env=self.env(),  # nosec B603: argument list
                              timeout=limit(60), stdin=subprocess.DEVNULL)

    def test_b1020_the_stand_in_takes_a_delete_for_a_runner_stack_that_was_left_and_nothing_goes_with_it(self) -> None:
        self.left()
        before = self.world()
        p = self.aws("cloudformation", "delete-stack", "--stack-name", RUNNER)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        after = self.world()
        self.assertIsNone(self.state_of(RUNNER), "the stack is gone")
        self.assertEqual(after.get("kms", {}), before.get("kms", {}), "no key is scheduled for deletion: the stack had none")
        self.assertEqual(after.get("buckets", {}), before.get("buckets", {}))

    def test_b1020_the_stand_in_lets_a_stack_appear_as_an_interrupted_deploy_leaves_it(self) -> None:
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "stack_left": RUNNER}])
        self.assertNotIn(RUNNER, self.world().get("stacks", {}), "TRIGGER PRESENT: the account has no such stack before the call")
        p = self.aws("cloudformation", "list-stacks")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        stack = self.world()["stacks"][RUNNER]
        self.assertEqual((stack["status"], stack["outputs"], stack["tags"], stack.get("resources", [])), (RIP, {}, {}, []))

    def test_b1020_the_stand_in_plays_a_stack_that_failed_to_delete_a_resource_and_takes_a_delete_that_retains_it(self) -> None:
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "stack_left": b1010.SECURITY, "status": "DELETE_FAILED", "resources": LEFT_SUBNET,
                                    "failed": failed_rows(LEFT_SUBNET)}])
        p = self.aws("cloudformation", "list-stacks")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        stack = self.world()["stacks"][b1010.SECURITY]
        self.assertEqual((stack["status"], stack["tags"], stack["resources"], stack.get("failed")), ("DELETE_FAILED", {}, LEFT_SUBNET, failed_rows(LEFT_SUBNET)))
        # the call that teardown makes for a stack of the stage that failed to delete a network resource: the stand-in takes it for this stack too,
        # so only teardown keeps it from a stack that it held (`HeldStackGetsNoDeleteCallCase`)
        p = self.aws("cloudformation", "delete-stack", "--stack-name", b1010.SECURITY, "--retain-resources", "LeftSubnet")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertEqual(self.state_of(b1010.SECURITY), "DELETE_COMPLETE_RETAINED")

    def test_b1020_the_stand_in_does_not_fire_an_event_before_the_event_that_it_stands_behind(self) -> None:
        self.set_scenario(on_call=[{"match": "cloudformation list-stack-resources", "stack_left": RUNNER},
                                   {"match": "cloudformation list-stacks", "after_event": 0, "stack_left": RUNNER, "status": "DELETE_FAILED"}])
        p = self.aws("cloudformation", "list-stacks")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertNotIn(RUNNER, self.world().get("stacks", {}), "a call holds the words of the second event, and the first has not fired: nothing appears")
        p = self.aws(*count_read())
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertEqual(self.state_of(RUNNER), RIP, "the first event fires on its own call")
        p = self.aws("cloudformation", "list-stacks")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertEqual(self.state_of(RUNNER), "DELETE_FAILED", "the second fires on the next call that holds its words")

    def test_b1020_the_stand_in_does_not_fire_such_an_event_on_the_call_that_fires_the_other(self) -> None:
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "stack_left": RUNNER},
                                   {"match": "cloudformation list-stacks", "after_event": 0, "stack_left": RUNNER, "status": "DELETE_FAILED"}])
        p = self.aws("cloudformation", "list-stacks")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertEqual(self.state_of(RUNNER), RIP, "one call fires the first event alone, though it holds the words of both")
        p = self.aws("cloudformation", "list-stacks")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertEqual(self.state_of(RUNNER), "DELETE_FAILED", "the next call fires the second")


class OtherNameLeftCase(b1010.StageBase):
    """(S1) Status and doctor read every stack with the stage's prefix, so a stack of a name that is none of the nine stacks of the stage can stand
    among the stacks that an interrupted deploy left. A deploy of the stage makes the nine and no other, and teardown takes a stack without the
    stage's tags only by one of the nine names. So the line of such a stack names it and its state and promises no deploy; the nine names keep the
    sentence they had. The exit codes and every other line are as before."""

    def test_b1020_status_and_doctor_promise_no_deploy_for_a_name_that_is_none_of_the_nine(self) -> None:
        self.deployed()
        for command, label in ((self.STATUS, "  left:     "), (self.DOCTOR, "WARN left-stack ")):
            with self.subTest(command=command[0]):
                before = self.run_full(*command)
                self.seed(b1010.REPORTS)
                p = self.run_full(*command)
                self.unseed(b1010.REPORTS)
                self.assertIn(b1010.REPORTS, p.stdout, "TRIGGER PRESENT: the command names the stack that was left")
                self.assertEqual(self.labelled(p, label), [OTHER_NAME.format(name=b1010.REPORTS)], self.out(p))
                self.assertNotIn(PROMISE, self.flat_all(p), "no deploy makes a stack of this name")
                self.assertEqual(self.lines_but(p, label), before.stdout.splitlines(), "every other line is that of the same command without the stack")
                self.assertEqual(p.returncode, before.returncode, "and so is the exit code")
                self.assert_no_delete_call()
                self.assertEqual(self.changes(), [], "a read changes nothing in the account")

    def test_b1020_teardown_does_not_remove_a_stack_of_such_a_name_while_it_stands_in_this_state(self) -> None:
        # what the sentence says of teardown, held by a run: the stage goes, and the stack of the tenth name stays as it was
        self.deployed()
        self.seed(b1010.REPORTS)
        said = self.run_full(*self.STATUS)
        self.assertEqual(self.labelled(said, "  left:     "), [OTHER_NAME.format(name=b1010.REPORTS)], "TRIGGER PRESENT: status says the sentence of this stack")
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        deleted = [c[c.index("--stack-name") + 1] for c in self.later("cloudformation", "delete-stack")]
        self.assertEqual(deleted, ["hamh-direct-control", "hamh-direct-data", b1010.NETWORK], "the stacks of the stage are deleted, and no delete call names the other")
        self.assertEqual(self.state_of(b1010.REPORTS), RIP, "the stack of the other name is as it was")
        self.assertIn(b1010.KEPT.format(name=b1010.REPORTS), self.flat_all(p), "teardown names it as kept")
        self.assertEqual(self.count_reads(), [b1010.read_call(b1010.REPORTS)], "the one read of what it holds is the one of status: teardown does not read it")

    def test_b1020_one_of_the_nine_keeps_its_sentence_on_a_deployed_stage(self) -> None:
        # the stage of three stacks, and the security stack of the stage left beside it
        self.deployed()
        for command, label in ((self.STATUS, "  left:     "), (self.DOCTOR, "WARN left-stack ")):
            with self.subTest(command=command[0]):
                before = self.run_full(*command)
                self.seed(b1010.SECURITY)
                p = self.run_full(*command)
                self.unseed(b1010.SECURITY)
                self.assertEqual(self.labelled(p, label), [b1010.LEFT.format(name=b1010.SECURITY)], self.out(p))
                self.assertEqual(p.returncode, before.returncode)

    def test_b1020_both_kinds_of_name_side_by_side_get_their_own_sentence(self) -> None:
        self.seed(b1010.REPORTS)
        self.seed(b1010.NETWORK)
        p = self.run_full(*self.STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(sorted(self.labelled(p, "  left:     ")), sorted([b1010.LEFT.format(name=b1010.NETWORK), OTHER_NAME.format(name=b1010.REPORTS)]))


class LeftWordsCase(HelperCase):
    """(S1) `pf_left_words` at the level of the helper: each of the nine names keeps both of its sentences, and a name that is none of them gets
    the one sentence that promises no deploy, also while a build runs."""

    FILES = RunnerReadCase.FILES

    def words(self, name: str, build: str = "") -> str:
        p = self.sh(WORDS_SNIPPET, *self.FILES, NAME=name, BUILD=build)
        self.assertEqual((p.returncode, p.stderr), (0, ""), p.stdout + p.stderr)
        return p.stdout

    def test_b1020_each_of_the_nine_keeps_both_sentences(self) -> None:
        for short in b1010.NINE:
            name = f"hamh-direct-{short}"
            with self.subTest(name=name):
                self.assertEqual(self.words(name), b1010.LEFT.format(name=name))
                self.assertEqual(self.words(name, "hamh-setup-runner-build:1"), b1010.LEFT_RUNNING.format(name=name, build="hamh-setup-runner-build:1"))

    def test_b1020_a_name_that_is_none_of_the_nine_is_promised_no_deploy(self) -> None:
        for name in OTHER_NAMES:
            with self.subTest(name=name):
                for build in ("", "hamh-setup-runner-build:1"):
                    said = self.words(name, build)
                    self.assertEqual(said, OTHER_NAME.format(name=name))
                    self.assertNotIn(PROMISE, said)
                    self.assertNotIn(RUNNING_PROMISE, said)


if __name__ == "__main__":
    unittest.main()
