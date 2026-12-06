"""A runner stack that names no bucket, on a stage that is deployed, driven without a terminal against the stand-in AWS CLI.

`./setup.sh --full` on a deployed stage builds nothing and removes a runner that an earlier setup left: it empties the runner's bucket and
deletes the runner stack `hamh-setup-runner`. A stack of that name that has no `SetupBucket` output is not a runner with a bucket. Before this
change the run took it for one in every state but REVIEW_IN_PROGRESS: it said that the runner is removed, tried to empty a bucket that
the stack does not name, printed RETAINED and ended with exit 8, on both routes and on every run. The update that installs the client it kept
did the same.

What these cases pin, state by state, as CloudFormation documents the states:

- ROLLBACK_COMPLETE (the first create failed and CloudFormation removed what it had made; only a delete is possible). A run that installs a
  runner deletes such a stack under the deploy lock before it makes the stack again. The run that installs no runner does the same act for a
  stack that carries setup's tag: it takes the lock, deletes the stack with no bucket step and says so (`DeletedCase`). A stack of that name
  without setup's tag, or whose tags cannot be read, is named and never touched (`NamedCase`).
- CREATE_FAILED and DELETE_FAILED (the stack can still hold resources): named by its state in one sentence, nothing removed, no stack deleted,
  exit 0, with or without setup's tag (`NamedCase`).
- CREATE_IN_PROGRESS (something is changing the stack): left alone, one sentence, exit 0 (`NamedCase`).
- any other state without a bucket: one general sentence, nothing removed (`NamedCase`).

In every case the record of calls is asserted: no call that empties a bucket, and a delete-stack call only in `DeletedCase`. `UnchangedCase`
holds what stays: `--keep-runner` removes and reads nothing, a stack of another name is never read, and a runner that names its bucket is
removed as before, whatever its state.

A run that installs a runner stops at a runner stack in DELETE_FAILED before its question and names the way out. For a stack that names no
bucket it no longer offers the full setup on a deployed stage as that way, because that run only names such a stack (`StuckCase`).

`BareCase` and `RemoveCase` play, at the level of the helper and with a stand-in for setup's call function, the answers that the stand-in
account does not give: every state and every form of the tags for the read (`rn_runner_bare`), and for the delete (`rn_remove`) a stack that
is no longer in ROLLBACK_COMPLETE at the look before the delete, a look that fails and a delete that CloudFormation refuses.
"""

from __future__ import annotations

import unittest

import test_setup_b1012_runner_stack_left_deployed as b1012
import test_setup_b1012_update_kept_client as kept
from setup_full_support import is_mutating
from test_setup_full_units import HelperCase

RUNNER = b1012.RUNNER
TAGS = {"project": "hyperscale-agent-meta-harness", "managed-by": "setup.sh"}
EMPTIES_A_BUCKET = tuple(b1012.EMPTIES_A_BUCKET) + (["s3api", "delete-bucket"], ["s3", "rb"])
NOTHING = "no bucket is emptied, nothing is removed and no stack is deleted"
CONSOLE = "in the CloudFormation console (account {account}, Region {region})"
ROLLED_BACK = (f"The stack {RUNNER} is ROLLBACK_COMPLETE and names no bucket: its first create failed, and CloudFormation removed what that create had "
               "made. It is not a runner, and a stack in this state can only be deleted.")
NO_TAG = (" It does not carry setup's tag project=hyperscale-agent-meta-harness, so " + NOTHING + ". If the stack is yours, delete it " + CONSOLE
          + "; a setup that installs a runner deletes it and makes the stack again.")
HALF_TAG = (" It carries the tag project=hyperscale-agent-meta-harness without the tag managed-by=setup.sh that setup writes beside it, so " + NOTHING
            + ". If the stack is yours, delete it " + CONSOLE + "; a setup that installs a runner deletes it and makes the stack again.")
TAGS_UNREAD = (" Setup could not read its tags, so " + NOTHING + ". If the stack is yours, delete it " + CONSOLE
               + "; a setup that installs a runner deletes it and makes the stack again.")
DELETED_LATER = (" It carries setup's tag, so it is deleted once the client is in place, as a setup that installs a runner deletes it before it makes "
                 "the stack (--keep-runner keeps it).")
# a preflight deletes nothing, so for that stack it says what a run without --preflight-only does
DELETED_BY_A_RUN = (" It carries setup's tag, so a run without --preflight-only deletes it once the client is in place, as a setup that installs a "
                    "runner deletes it before it makes the stack (--keep-runner keeps it); this preflight deletes nothing.")
DELETING = f"The stack {RUNNER} is in ROLLBACK_COMPLETE (an earlier create did not finish). It holds nothing, so it is deleted ..."
CREATE_FAILED = (f"The stack {RUNNER} is CREATE_FAILED and names no bucket: its create did not finish, and it can still hold what that create made. "
                 "It is not a runner with a bucket, so " + NOTHING + ". Look at it " + CONSOLE
                 + " to see what it holds; a setup that installs a runner deletes it and makes the stack again.")
DELETE_FAILED = (f"The stack {RUNNER} is DELETE_FAILED and names no bucket: an earlier delete of it did not finish, and it can still hold resources. "
                 "It is not a runner with a bucket, so " + NOTHING + ". Its events " + CONSOLE
                 + " say what is stuck; delete it there. A setup that installs a runner stops at a stack in this state.")
CHANGING = (f"The stack {RUNNER} is {{state}} and names no bucket: something is changing it right now, so this run leaves it alone: " + NOTHING
            + ". Run {command} again when it has settled.")
OTHER = (f"The stack {RUNNER} is {{state}} and names no bucket: it has no SetupBucket output, so it is not a runner that setup can remove: " + NOTHING
         + ". Look at it " + CONSOLE + ".")
TAG_READ = ["cloudformation", "describe-stacks", "--stack-name", RUNNER, "--query", "Stacks[0].Tags[].[Key,Value]", "--output", "text"]
# The way out of the standing sentence (--status, --doctor, and a run that says a runner is still installed). For a runner that names its bucket it is
# OLD_WAY. For a stack that names no bucket on a deployed stage it says what ./setup.sh --full does there for the state of the stack.
OLD_WAY = ("To remove only the runner, run ./setup.sh --full: the stage is deployed, so that run builds nothing and removes the runner. "
           "./setup.sh --teardown removes the stage and the runner.")
NOT_DEPLOYED_WAY = "Run ./setup.sh --full to finish the setup, or ./setup.sh --teardown to remove the stage and the runner."
FULL_ON_STAGE = "./setup.sh --full builds nothing on the deployed stage"
PAIR = "the two tags that setup writes (project=hyperscale-agent-meta-harness and managed-by=setup.sh)"
WAY_ROLLED_BACK = (f"The stack is ROLLBACK_COMPLETE without a bucket: {FULL_ON_STAGE} and deletes the stack when it carries {PAIR}; without them "
                   "that run names the stack and leaves it.")
WAY_CHANGING = ("The stack is {state} without a bucket: something is changing it right now. " + FULL_ON_STAGE
                + " and leaves such a stack alone until it has settled.")
WAY_OTHER = "The stack is {state} without a bucket: " + FULL_ON_STAGE + ", names the stack and removes nothing. Look at the stack " + CONSOLE + "."
WAY_UNKNOWN = (f"The stack has no bucket: {FULL_ON_STAGE} and names such a stack by its state. That run deletes one whose first create rolled back "
               f"(ROLLBACK_COMPLETE) when it carries {PAIR}, and removes nothing of any other.")
# What the standing sentence says of a teardown for a stack that names no bucket: a teardown removes a runner by its tag and its SetupBucket output, so
# it leaves such a stack. When no look read the state of the stack, the sentence says only that the teardown says what it does with the stack.
TEARDOWN_WAY = " ./setup.sh --teardown removes the stage and leaves this stack."
TEARDOWN_UNSEEN = " ./setup.sh --teardown removes the stage and says what it does with this stack."
TEARDOWN_RUNNER = "removes the stage and the runner"
# issue 1048: a teardown deletes setup's own stack whose first create rolled back (both tags, no live resource), so for that state the sentence names both outcomes
TEARDOWN_ROLLED = (" ./setup.sh --teardown removes {what}, and it deletes this stack when the stack carries the two tags that setup writes "
                   "(project=hyperscale-agent-meta-harness and managed-by=setup.sh) and holds no live resource; otherwise it leaves this stack.")
# issue 1048: on a stage that is not deployed the way out for a stack without a bucket no longer says that a teardown removes the runner
NOT_DEPLOYED_BARE = "Run ./setup.sh --full to finish the setup."


def teardown_way(way: str, what: str = "the stage") -> str:
    """What the standing sentence says of a teardown after `way`, for the state that `way` names."""
    if way == WAY_UNKNOWN:
        return TEARDOWN_UNSEEN
    if way == WAY_ROLLED_BACK:
        return TEARDOWN_ROLLED.format(what=what)
    return TEARDOWN_WAY
THROTTLED = "An error occurred (Throttling) when calling the DescribeStacks operation: Rate exceeded"


class NoBucketBase(b1012.DeployedBase):
    """A deployed stage, then a stack of the runner's name that has no output, then the run under test."""

    def fill(self, text: str, **kw) -> str:
        return text.format(account=self.ACCOUNT, region=self.REGION, **kw)

    def assert_no_removal_said(self, said: str) -> None:
        for words in (b1012.REMOVED_LATER, "Removing the runner stack", "RETAINED", "could not be removed", "could not be emptied", "bucket none",
                      b1012.STILL_INSTALLED, b1012.AUTHORITY):
            self.assertNotIn(words, said)

    def assert_no_bucket_call(self) -> None:
        self.assertEqual([c for c in self.later() if c[:2] in EMPTIES_A_BUCKET], [], "no call that empties or deletes a bucket")
        self.assertEqual(self.later("cloudformation", "deploy"), [], "no deploy")

    def assert_untouched(self, state: str) -> None:
        """The record of calls since the mark: no delete-stack call, no call that empties a bucket, no deploy and no other change; the stack is as it was."""
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "no delete-stack call")
        self.assert_no_bucket_call()
        self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "the run changed nothing in the account")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], state, "the stack is as it was")

    def named(self, args: tuple, want: str, **stack):
        """The run names the stack once with `want`, says nothing of a removal, changes nothing and ends with 0."""
        self.seed_stack(**stack)
        self.mark = len(self.calls())
        p = self.run_full(*args)
        said = self.said(p)
        self.assertIn("already deployed", said, "TRIGGER PRESENT: the stage is deployed\n" + self.out(p))
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(want), 1, "one sentence names the stack:\n" + self.out(p))
        self.assert_no_removal_said(said)
        self.assert_untouched(stack["status"])
        self.assertEqual(self.receipt().get("retained", ""), "", "nothing is listed as RETAINED")
        return p


class NamedCase(NoBucketBase):
    """The stack is named by its state, nothing is removed, no stack is deleted, and the run ends with 0."""

    def test_b1018_rollback_complete_without_setups_tag_is_named_and_never_touched(self) -> None:
        self.named(self.ARGS, ROLLED_BACK + self.fill(NO_TAG), status="ROLLBACK_COMPLETE")
        self.assertEqual(self.later(*TAG_READ[:4]).count(TAG_READ), 1, "its tags were read once")

    def test_b1018_create_failed_is_named_and_nothing_is_removed(self) -> None:
        self.named(self.ARGS, self.fill(CREATE_FAILED), status="CREATE_FAILED")

    def test_b1018_delete_failed_is_named_and_nothing_is_removed(self) -> None:
        self.named(self.ARGS, self.fill(DELETE_FAILED), status="DELETE_FAILED")

    def test_b1018_create_in_progress_is_left_alone(self) -> None:
        self.named(self.ARGS, CHANGING.format(state="CREATE_IN_PROGRESS", command="./setup.sh --full"), status="CREATE_IN_PROGRESS")

    def test_b1018_the_local_route_names_rollback_complete_without_setups_tag(self) -> None:
        self.local_tools()
        self.named(self.LOCAL, ROLLED_BACK + self.fill(NO_TAG), status="ROLLBACK_COMPLETE")

    def test_b1018_the_local_route_names_create_failed(self) -> None:
        self.local_tools()
        self.named(self.LOCAL, self.fill(CREATE_FAILED), status="CREATE_FAILED")

    def test_b1018_the_local_route_names_delete_failed(self) -> None:
        self.local_tools()
        self.named(self.LOCAL, self.fill(DELETE_FAILED), status="DELETE_FAILED")

    def test_b1018_the_local_route_leaves_create_in_progress_alone(self) -> None:
        self.local_tools()
        self.named(self.LOCAL, CHANGING.format(state="CREATE_IN_PROGRESS", command="./setup.sh --full --build-on local"), status="CREATE_IN_PROGRESS")

    def test_b1018_setups_tag_does_not_make_a_stack_that_can_hold_resources_go(self) -> None:
        # only a stack in ROLLBACK_COMPLETE holds nothing by its state: a failed create or a failed delete with setup's tag is still only named
        for state, want in (("CREATE_FAILED", CREATE_FAILED), ("DELETE_FAILED", DELETE_FAILED)):
            with self.subTest(state=state):
                self.named(self.ARGS, self.fill(want), status=state, tags=dict(TAGS))
                self.assertEqual(self.later(*TAG_READ[:4]).count(TAG_READ), 0, "its tags decide nothing, so they are not read")

    def test_b1018_tags_that_cannot_be_read_leave_the_stack_untouched(self) -> None:
        self.set_scenario(faults=[{"match": f"describe-stacks --stack-name {RUNNER} --query Stacks[0].Tags", "exit": 254, "stderr": THROTTLED}])
        self.named(self.ARGS, ROLLED_BACK + self.fill(TAGS_UNREAD), status="ROLLBACK_COMPLETE", tags=dict(TAGS))
        self.assertTrue(self.world().get("faults_seen", {}).get("0"), "TRIGGER PRESENT: the read of the tags failed")

    def test_b1018_a_tag_of_another_project_leaves_the_stack_untouched(self) -> None:
        self.named(self.ARGS, ROLLED_BACK + self.fill(NO_TAG), status="ROLLBACK_COMPLETE", tags={"project": "something-else", "managed-by": "setup.sh"})

    def test_b1018_one_of_setups_two_tags_leaves_the_stack_untouched(self) -> None:
        # setup's own tag is the pair the install writes on its runner stack: project=<the project tag> and managed-by=setup.sh. Every stack of the
        # stage carries the project tag, so that tag alone does not make a stack setup's own to delete.
        self.named(self.ARGS, ROLLED_BACK + self.fill(HALF_TAG), status="ROLLBACK_COMPLETE", tags={"project": "hyperscale-agent-meta-harness"})
        self.assertEqual(self.later(*TAG_READ), [TAG_READ], "one read of the tags and no further call for the second tag")

    def test_b1018_the_local_route_leaves_a_stack_with_one_of_the_two_tags_untouched(self) -> None:
        self.local_tools()
        self.named(self.LOCAL, ROLLED_BACK + self.fill(HALF_TAG), status="ROLLBACK_COMPLETE",
                   tags={"project": "hyperscale-agent-meta-harness", "managed-by": "something-else"})

    def test_b1018_any_other_state_without_a_bucket_is_named_too(self) -> None:
        for state in ("ROLLBACK_FAILED", "UPDATE_ROLLBACK_COMPLETE", "CREATE_COMPLETE"):
            with self.subTest(state=state):
                self.named(self.ARGS, self.fill(OTHER, state=state), status=state, tags=dict(TAGS))

    def test_b1018_another_state_that_is_being_changed_is_left_alone_too(self) -> None:
        self.named(self.ARGS, CHANGING.format(state="DELETE_IN_PROGRESS", command="./setup.sh --full"), status="DELETE_IN_PROGRESS", tags=dict(TAGS))

    def test_b1018_a_preflight_says_the_same_sentence_and_ends_with_0(self) -> None:
        for state, want, tags in (("ROLLBACK_COMPLETE", ROLLED_BACK + self.fill(NO_TAG), {}), ("CREATE_FAILED", self.fill(CREATE_FAILED), {}),
                                  ("ROLLBACK_COMPLETE", ROLLED_BACK + DELETED_BY_A_RUN, dict(TAGS))):
            with self.subTest(state=state, tags=bool(tags)):
                self.seed_stack(status=state, tags=tags)
                self.mark = len(self.calls())
                p = self.run_full(*self.ARGS, "--preflight-only")
                said = self.said(p)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertEqual(said.count(want), 1, self.out(p))
                self.assertNotIn(DELETED_LATER, said, "a preflight deletes nothing and does not say that the stack is deleted")
                self.assert_no_removal_said(said)
                self.assert_untouched(state)


class DeletedCase(NoBucketBase):
    """ROLLBACK_COMPLETE with setup's tag: the run does what a run that installs a runner does with such a stack, under the deploy lock, with no bucket step."""

    def deleted(self, args: tuple):
        self.seed_stack(status="ROLLBACK_COMPLETE", tags=dict(TAGS))
        self.mark = len(self.calls())
        p = self.run_full(*args)
        said = self.said(p)
        self.assertIn("already deployed", said, "TRIGGER PRESENT: the stage is deployed\n" + self.out(p))
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(ROLLED_BACK + DELETED_LATER), 1, self.out(p))
        self.assertEqual(said.count(DELETING), 1, "the sentence of the delete, without the words about making the stack again:\n" + self.out(p))
        self.assertNotIn("and made again", said)
        self.assertIn(f"the stack {RUNNER} is deleted", said)
        self.assert_no_removal_said(said)
        self.assert_no_bucket_call()
        calls = self.normalized_calls()[self.mark:]
        deletes = [n for n, c in enumerate(calls) if c[:2] == ["cloudformation", "delete-stack"]]
        self.assertEqual(len(deletes), 1, "one delete-stack call")
        self.assertEqual(calls[deletes[0]][:4], ["cloudformation", "delete-stack", "--stack-name", RUNNER], "for the stack of setup's exact runner name")
        self.assertNotIn("--role-arn", calls[deletes[0]], "the plain delete of the run that installs a runner")
        takes = [n for n, c in enumerate(calls) if c[:2] == ["ssm", "put-parameter"]]
        gives = [n for n, c in enumerate(calls) if c[:2] == ["ssm", "delete-parameter"]]
        self.assertTrue(takes and gives, "the deploy lock was taken and given back")
        self.assertLess(takes[0], deletes[0], "the delete is made under the deploy lock")
        self.assertLess(deletes[0], gives[-1], "and the lock is given back after it")
        self.assertNotIn(RUNNER, self.world()["stacks"], "the stack is gone")
        self.assertEqual(self.receipt().get("retained", ""), "", "nothing is listed as RETAINED")
        return p

    def test_b1018_rollback_complete_with_setups_tag_is_deleted_under_the_lock_without_a_bucket_step(self) -> None:
        self.deleted(self.ARGS)

    def test_b1018_the_local_route_deletes_it_the_same_way(self) -> None:
        self.local_tools()
        self.deleted(self.LOCAL)

    def test_b1018_without_the_lock_nothing_is_deleted(self) -> None:
        refused = "An error occurred (AccessDeniedException) when calling the PutParameter operation: this identity may not write the parameter"
        self.set_scenario(faults=[{"match": "ssm put-parameter --name /hamh/direct/deploy-lock", "exit": 254, "stderr": refused}])
        self.seed_stack(status="ROLLBACK_COMPLETE", tags=dict(TAGS))
        self.mark = len(self.calls())
        p = self.run_full(*self.ARGS)
        self.assertTrue(self.world().get("faults_seen", {}).get("0"), "TRIGGER PRESENT: the lock could not be written\n" + self.out(p))
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "no delete without the deploy lock")
        self.assert_no_bucket_call()
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "ROLLBACK_COMPLETE")


class RefusedDeleteCase(NoBucketBase):
    """ROLLBACK_COMPLETE with setup's tag, and CloudFormation refuses the delete: the stack is named RETAINED as a removal that failed is named, and
    the run goes on to its end (exit 8, the word in the receipt). Before, the run ended with exit 5 before its Rules step."""

    REFUSED = "An error occurred (AccessDenied) when calling the DeleteStack operation: this identity may not delete the stack"

    def refused(self, args: tuple):
        self.seed_stack(status="ROLLBACK_COMPLETE", tags=dict(TAGS))
        self.set_scenario(faults=[{"match": f"cloudformation delete-stack --stack-name {RUNNER}", "exit": 254, "stderr": self.REFUSED}])
        self.mark = len(self.calls())
        p = self.run_full(*args)
        said = self.said(p)
        self.assertEqual(len(self.later("cloudformation", "delete-stack")), 1, "TRIGGER PRESENT: one delete was tried\n" + self.out(p))
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "ROLLBACK_COMPLETE", "TRIGGER PRESENT: the delete was refused and the stack stands")
        self.assertEqual(said.count(DELETING), 1, self.out(p))
        self.assertNotIn(f"the stack {RUNNER} is deleted", said)
        # named as a removal that failed is named
        self.assertEqual(said.count(f"RETAINED stack {RUNNER}: the stack could not be deleted: {self.REFUSED}"), 1, self.out(p))
        self.assertEqual(said.count(f"You can remove the stack yourself (account {self.ACCOUNT}, Region {self.REGION}) with: "
                                    f"aws cloudformation delete-stack --stack-name {RUNNER}"), 1, self.out(p))
        # the run went on to its end: the steps after the runner's, the closing lines and exit 8
        self.assertIn("rules are in place", said, "the Rules step ran:\n" + self.out(p))
        self.assertIn("ham doctor found no failing check", said, "the smoke check ran:\n" + self.out(p))
        self.assertIn("setup is done, but the runner could not be removed (see RETAINED above). To remove only the runner, run the command printed "
                      "after RETAINED.", said)
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assertNotIn(f"could not delete the stack {RUNNER} that is in ROLLBACK_COMPLETE", said, "the sentence of the run that installs a runner")
        self.assert_no_bucket_call()
        calls = self.normalized_calls()[self.mark:]
        takes = [n for n, c in enumerate(calls) if c[:2] == ["ssm", "put-parameter"]]
        gives = [n for n, c in enumerate(calls) if c[:2] == ["ssm", "delete-parameter"]]
        self.assertTrue(takes and gives, "the deploy lock was taken and given back")
        self.assertEqual(self.receipt().get("retained"), f"stack {RUNNER}", "the word in the receipt")
        s = self.run_full("--status", "--profile", "work", "--region", "us-east-1")
        self.assertEqual(s.returncode, 8, s.stdout)
        self.assertIn(f"RETAINED stack {RUNNER}", s.stdout)
        return p

    def test_b1018_a_refused_delete_is_named_retained_and_the_run_goes_on_to_its_end(self) -> None:
        self.refused(self.ARGS)

    def test_b1018_the_local_route_names_a_refused_delete_the_same_way(self) -> None:
        self.local_tools()
        self.refused(self.LOCAL)

    def test_b1018_once_the_delete_works_the_next_run_deletes_the_stack_and_clears_the_word(self) -> None:
        self.refused(self.ARGS)
        self.set_scenario(faults=[])
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"the stack {RUNNER} is deleted", self.said(p))
        self.assertNotIn(RUNNER, self.world()["stacks"])
        self.assertEqual(self.receipt().get("retained", ""), "")


class UnchangedCase(NoBucketBase):
    """What stays as it was."""

    def test_b1018_keep_runner_reads_nothing_and_deletes_nothing(self) -> None:
        self.seed_stack(status="ROLLBACK_COMPLETE", tags=dict(TAGS))
        self.mark = len(self.calls())
        p = self.run_full(*self.ARGS, "--keep-runner")
        said = self.said(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn("names no bucket", said, "with --keep-runner nothing is removed, so nothing is read")
        self.assertEqual(self.later(*TAG_READ[:4]).count(TAG_READ), 0)
        self.assert_untouched("ROLLBACK_COMPLETE")

    def test_b1018_a_stack_of_another_name_is_never_read(self) -> None:
        other = RUNNER + "-of-someone"
        w = self.open_world()
        w.w["stacks"][other] = {"outputs": {}, "status": "ROLLBACK_COMPLETE", "tags": dict(TAGS)}
        w.save()
        self.mark = len(self.calls())
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual([c for c in self.normalized_calls()[self.mark:] if other in c], [], "no call names that stack")
        self.assertEqual(self.world()["stacks"][other]["status"], "ROLLBACK_COMPLETE")
        self.assertNotIn("names no bucket", self.said(p))

    def test_b1018_a_runner_that_names_its_bucket_is_removed_as_before_whatever_its_state(self) -> None:
        for state in ("CREATE_COMPLETE", "DELETE_FAILED", "UPDATE_ROLLBACK_COMPLETE"):
            with self.subTest(state=state):
                self.seed_runner()
                w = self.open_world()
                w.w["stacks"][RUNNER]["status"] = state
                w.save()
                self.mark = len(self.calls())
                p = self.run_full(*self.ARGS)
                said = self.said(p)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertIn(b1012.REMOVED_LATER, said)
                self.assertIn(f"Removing the runner stack {RUNNER} and its bucket {self.bucket} ...", said)
                self.assertIn("runner removed", said)
                self.assertNotIn("names no bucket", said)
                self.assertFalse(self.runner_installed())
                self.assertEqual(self.later(*TAG_READ[:4]).count(TAG_READ), 0, "a runner that names its bucket has no tags read here")


class StatusWayCase(NoBucketBase):
    """--status and --doctor on a deployed stage with a stack that names no bucket (the check's runs t30): the runner's line keeps its start and no
    longer says that ./setup.sh --full removes the runner, which that run does not do for such a stack: it says what that run does for the state."""

    def test_b1018_status_and_doctor_say_what_a_full_setup_does_for_the_state(self) -> None:
        for state, way in (("CREATE_FAILED", self.fill(WAY_OTHER, state="CREATE_FAILED")), ("ROLLBACK_COMPLETE", WAY_ROLLED_BACK)):
            for command in (self.STATUS, self.DOCTOR):
                with self.subTest(state=state, command=command[0]):
                    self.no_runner_stack()
                    self.seed_stack(status=state, tags=dict(TAGS))
                    self.mark = len(self.calls())
                    p = self.run_full(*command)
                    line = self.runner_line(p, command)
                    self.assertTrue(line.startswith(f"{b1012.STILL_INSTALLED} {self.ACCOUNT} (bucket none)."), "TRIGGER PRESENT: the standing sentence\n" + line)
                    self.assertIn(b1012.AUTHORITY, line)
                    self.assertNotIn("that run builds nothing and removes the runner", line)
                    self.assertNotIn("To remove only the runner", line)
                    self.assertTrue(line.endswith(way + teardown_way(way)), line)
                    self.assertNotIn(TEARDOWN_RUNNER, line, "a teardown leaves a stack that names no bucket")
                    self.assertEqual(self.later(*TAG_READ), [], "a read makes no tag read: the run that would delete reads the tags")
                    self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "status and doctor change nothing")
                    self.assertEqual(self.world()["stacks"][RUNNER]["status"], state)

    def test_b1018_a_runner_that_names_its_bucket_keeps_the_way_out_it_had(self) -> None:
        # regression: passes before the change
        self.seed_runner()
        for command in (self.STATUS, self.DOCTOR):
            with self.subTest(command=command[0]):
                p = self.run_full(*command)
                line = self.runner_line(p, command)
                self.assertTrue(line.startswith(f"{b1012.STILL_INSTALLED} {self.ACCOUNT} (bucket {self.bucket})."), line)
                self.assertTrue(line.endswith(OLD_WAY), line)


class StuckCase(NoBucketBase):
    """A run that installs a runner stops at a runner stack in DELETE_FAILED before its question. For a stack that names no bucket it no longer says
    that a full setup on a deployed stage empties the bucket and deletes the stack: that run only names such a stack. The delete by hand with the
    CDK CloudFormation execution role stays, without a bucket to empty first."""

    def stuck(self):
        self.mark = len(self.calls())
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 7, self.out(p))
        said = self.said(p)
        self.assertIn(f"the runner stack {RUNNER} is in DELETE_FAILED: an earlier removal did not finish, and CloudFormation cannot install it again", said)
        self.assertIn("Then run ./setup.sh --update again. Nothing was changed.", said)
        self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "nothing was changed")
        return said

    def test_b1018_an_update_that_stops_at_a_failed_delete_without_a_bucket_does_not_promise_its_removal(self) -> None:
        self.commit_more()
        self.seed_stack(status="DELETE_FAILED")
        said = self.stuck()
        self.assertNotIn("run ./setup.sh --full: it builds nothing, empties the bucket", said)
        self.assertNotIn("empty the bucket", said)
        self.assertIn(self.fill("The stack names no bucket, so ./setup.sh --full on a deployed stage names it and does not remove it. Its events " + CONSOLE
                                + " say what is stuck. Remove it yourself: run aws cloudformation delete-stack --stack-name " + RUNNER
                                + " --role-arn arn:aws:iam::{account}:role/cdk-"), said)

    def test_b1018_a_runner_in_a_failed_delete_that_names_its_bucket_keeps_the_way_out_it_had(self) -> None:
        self.commit_more()
        self.seed_runner()
        w = self.open_world()
        w.w["stacks"][RUNNER]["status"] = "DELETE_FAILED"
        w.save()
        said = self.stuck()
        self.assertIn(f"On a deployed stage, run ./setup.sh --full: it builds nothing, empties the bucket {self.bucket} and deletes the stack", said)
        self.assertIn(f"Or remove it yourself: empty the bucket {self.bucket} (every version), then run aws cloudformation delete-stack --stack-name {RUNNER} --role-arn", said)
        self.assertNotIn("The stack names no bucket", said)


class KeptClientCase(kept.KeptClientBase):
    """The update that installs the client it kept installs no runner and would remove one: it reads the stack the same way."""

    def fill(self, text: str, **kw) -> str:
        return text.format(account=self.ACCOUNT, region=self.REGION, **kw)

    def test_b1018_that_update_names_a_stack_without_a_bucket_and_ends_with_0(self) -> None:
        for state, want in (("ROLLBACK_COMPLETE", ROLLED_BACK + self.fill(NO_TAG)), ("CREATE_FAILED", self.fill(CREATE_FAILED)),
                            ("CREATE_IN_PROGRESS", CHANGING.format(state="CREATE_IN_PROGRESS", command="./setup.sh --update"))):
            with self.subTest(state=state):
                self.seed_stack(status=state)
                p = self.run_full(*self.UPDATE, "--dry-run")
                said = self.words(p)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertIn(kept.USED_AGAIN, said, "TRIGGER PRESENT: this run would install the kept client")
                self.assertEqual(said.count(want), 1, self.out(p))
                self.assertEqual(self.later("cloudformation", "delete-stack"), [])
                self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "a dry run changes nothing")

    def test_b1018_that_update_ends_with_0_and_removes_nothing_for_a_failed_create(self) -> None:
        self.seed_stack(status="CREATE_FAILED")
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(self.fill(CREATE_FAILED)), 1, self.out(p))
        for words in (b1012.REMOVED_LATER, "Removing the runner stack", "RETAINED", "could not be removed"):
            self.assertNotIn(words, said)
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "no delete-stack call")
        self.assertEqual([c for c in self.later() if c[:2] in EMPTIES_A_BUCKET], [], "no call that empties a bucket")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "CREATE_FAILED")
        self.assertEqual(self.receipt().get("retained", ""), "", "nothing is listed as RETAINED")

    def test_b1018_that_update_deletes_a_rolled_back_stack_with_setups_tag_under_the_lock(self) -> None:
        self.seed_stack(status="ROLLBACK_COMPLETE", tags=dict(TAGS))
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(ROLLED_BACK + DELETED_LATER), 1, self.out(p))
        self.assertEqual(len(self.later("cloudformation", "delete-stack", "--stack-name", RUNNER)), 1)
        self.assertEqual([c for c in self.later() if c[:2] in EMPTIES_A_BUCKET], [], "no call that empties a bucket")
        self.assertNotIn(RUNNER, self.world()["stacks"], "the stack is gone")

    # The standing sentence ("is still installed ... (bucket none) ... that run builds nothing and removes the runner") is not true of a stack that names
    # no bucket. The update that may install the client it kept holds it back until it knows its route, as it does for REVIEW_IN_PROGRESS: the update
    # that installs that client names the stack by its state alone; one that keeps the stack or installs a runner after all says what it said.
    STANDING = (b1012.STILL_INSTALLED, b1012.AUTHORITY, "bucket none", "that run builds nothing and removes the runner")

    def test_b1018_that_update_holds_the_standing_sentence_back_for_a_stack_without_a_bucket(self) -> None:
        for state, want in (("CREATE_FAILED", self.fill(CREATE_FAILED)), ("ROLLBACK_COMPLETE", ROLLED_BACK + self.fill(NO_TAG)),
                            ("CREATE_COMPLETE", self.fill(OTHER, state="CREATE_COMPLETE"))):
            with self.subTest(state=state):
                self.seed_stack(status=state)
                p = self.run_full(*self.UPDATE, "--dry-run")
                said = self.words(p)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertIn(kept.USED_AGAIN, said, "TRIGGER PRESENT: this run would install the kept client")
                self.assertEqual(said.count(want), 1, "TRIGGER PRESENT: the stack is named by its state\n" + self.out(p))
                for words in self.STANDING:
                    self.assertNotIn(words, said, self.out(p))

    def test_b1018_that_update_installs_the_kept_client_without_the_standing_sentence(self) -> None:
        self.seed_stack(status="CREATE_FAILED")
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(self.fill(CREATE_FAILED)), 1, "TRIGGER PRESENT: the stack is named by its state\n" + self.out(p))
        for words in self.STANDING:
            self.assertNotIn(words, said, self.out(p))

    def test_b1018_keep_runner_on_that_update_says_the_standing_sentence_once_as_before(self) -> None:
        # regression: passes before the change. With --keep-runner nothing is removed and nothing is read, so the run says what it said
        self.seed_stack(status="CREATE_FAILED")
        p = self.run_full(*self.UPDATE, "--keep-runner")
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(b1012.STILL_INSTALLED), 1, self.out(p))
        self.assertNotIn("and names no bucket", said, "what the stack is was not read")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [])
        self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "the run changed nothing in the account")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "CREATE_FAILED")

    def test_b1018_an_update_with_a_kept_client_that_deploys_says_the_standing_sentence_once_before_its_plan(self) -> None:
        # regression: passes before the change. --force-deploy builds and deploys, so this update installs a runner: the sentence is said once the
        # run knows that, before its plan, and the stack is deleted and made again where the runner is installed
        self.seed_stack(status="CREATE_FAILED")
        p = self.run_full(*self.UPDATE, "--force-deploy")
        said = self.words(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn(kept.USED_AGAIN, said, "TRIGGER PRESENT: the kept client is not installed alone")
        self.assertEqual(len(self.deploy_starts()), self.starts + 1, "TRIGGER PRESENT: a build ran")
        self.assertEqual(said.count(b1012.STILL_INSTALLED), 1, self.out(p))
        self.assertLess(said.index(b1012.STILL_INSTALLED), said.index("== What setup will do"), "before the plan")
        self.assertNotIn("and names no bucket", said, "the sentence of a run that installs no runner")
        self.assertEqual(len(self.later("cloudformation", "deploy", "--stack-name", RUNNER)), 1, "the update's own deploy makes the stack")

    def test_b1018_an_update_with_a_kept_client_on_a_stage_that_is_being_changed_says_the_standing_sentence_as_before(self) -> None:
        # regression: passes before the change. Only on a deployed stage can an update install the client it kept: this one ends before that is
        # decided, and says what it said, where it said it
        w = self.open_world()
        w.w["stacks"]["hamh-direct-control"]["status"] = "UPDATE_IN_PROGRESS"
        w.save()
        self.seed_stack(status="CREATE_FAILED")
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("is being changed right now: hamh-direct-control UPDATE_IN_PROGRESS", said, "TRIGGER PRESENT: the run ended before it knew its route")
        self.assertEqual(said.count(b1012.STILL_INSTALLED), 1, self.out(p))
        self.assertLess(said.index(b1012.STILL_INSTALLED), said.index("is being changed right now"), "before the line that ends the run")
        self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "the run changed nothing in the account")


STUB = r"""
say() { printf '%s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*" >&2
  AWS_ERR=""
  AWS_RC=0
  case "$*" in
    *"Stacks[0].Tags"*)
      if [ -n "$TAGFAIL" ]; then AWS_OUT=""; AWS_ERR=$TAGFAIL; AWS_RC=254; return 254; fi
      AWS_OUT=$TAGSOUT ;;
    "cloudformation describe-stacks"*)
      if [ -n "$LOOKFAIL" ]; then AWS_OUT=""; AWS_ERR=$LOOKFAIL; AWS_RC=254; return 254; fi
      AWS_OUT=$STATE ;;
    "cloudformation delete-stack"*)
      if [ -n "$DELFAIL" ]; then AWS_OUT=""; AWS_ERR=$DELFAIL; AWS_RC=254; return 254; fi
      AWS_OUT="" ;;
    "cloudformation wait stack-delete-complete"*)
      if [ -n "${WAITFAIL:-}" ]; then AWS_OUT=""; AWS_ERR=$WAITFAIL; AWS_RC=255; return 255; fi
      AWS_OUT="" ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
ACCOUNT=$OWN_ACCOUNT
REGION=$OWN_REGION
STAGE_STATE=complete
RN_EXISTS=$EXISTS
RN_BUCKET=$BUCKET
RN_RUNNER_STATE=$KNOWN
KEEP_RUNNER=$KEEP
"""
BARE_SNIPPET = STUB + r"""
if rn_runner_bare; then
  printf 'RETURNED 0 bare=%s act=%s tags=%s\n' "$RN_BARE" "$RN_BARE_ACT" "$RN_BARE_TAGS"
  rn_bare_text
  printf '\n'
else
  printf 'RETURNED %s bare=%s act=%s tags=%s\n' "$?" "$RN_BARE" "$RN_BARE_ACT" "$RN_BARE_TAGS"
fi
"""
REMOVE_SNIPPET = STUB + r"""
rn_remove_blocked() { return 1; }
RN_BARE_ACT=$ACT
rn_remove
printf 'RETURNED %s exists=%s left=%s\n' "$?" "$RN_EXISTS" "$RUNNER_LEFT"
"""
# `rn_prepare_stack` as the run that installs a runner calls it (no second word) and as the run that installs none calls it (`gone`)
PREPARE_SNIPPET = STUB + r"""
rn_prepare_stack "$SETUP_RUNNER_STACK" $MODE
printf 'RETURNED %s why=[%s]\n' "$?" "${RN_LEFT_WHY:-}"
"""
OWN_TAGS = "project\thyperscale-agent-meta-harness\nmanaged-by\tsetup.sh"
TAG_CALL = "CALL cloudformation describe-stacks --stack-name hamh-setup-runner --query Stacks[0].Tags[].[Key,Value] --output text"


WAY_SNIPPET = r"""
say() { printf '%s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_ERR=""
  AWS_RC=0
  case "$1 $2" in
    "cloudformation describe-stacks")
      if [ -n "$LOOKFAIL" ]; then AWS_OUT=""; AWS_ERR=$LOOKFAIL; AWS_RC=254; return 254; fi
      AWS_OUT=$STATE ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
ACCOUNT=$OWN_ACCOUNT
REGION=$OWN_REGION
STAGE_STATE=$STAGE
RN_EXISTS=1
RN_BUCKET=$BUCKET
RN_RUNNER_STATE=$KNOWN
if [ "$HOW" = words ]; then
  rn_runner_words
  printf 'WORDS %s\n' "$RN_RUNNER_WORDS"
else
  printf 'WORDS %s\n' "$(rn_standing_text)"
fi
"""


class StandingWayCase(HelperCase):
    """The way out of the standing sentence at the level of the helper: `rn_runner_words` (--status and --doctor: one look at the state, no read of the
    tags) and `rn_standing_text` as a run says it (the state as the run's own look left it, no call)."""

    ACCOUNT = "210987654321"
    REGION = "us-east-1"
    LOOK = f"CALL cloudformation describe-stacks --stack-name {RUNNER} --query Stacks[0].StackStatus --output text"
    START = f"the runner stack {RUNNER} is still installed in account 210987654321 (bucket none). While it exists, anyone who may start a build of its "

    def fill(self, text: str, **kw) -> str:
        return text.format(account=self.ACCOUNT, region=self.REGION, **kw)

    def way(self, how: str = "words", state: str = "", known: str = "", bucket: str = "", stage: str = "complete", lookfail: str = "") -> tuple:
        p = self.sh(WAY_SNIPPET, "lib", "runner", HOW=how, STATE=state, KNOWN=known, BUCKET=bucket, STAGE=stage, LOOKFAIL=lookfail,
                    OWN_ACCOUNT=self.ACCOUNT, OWN_REGION=self.REGION)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        lines = p.stdout.splitlines()
        return [c for c in lines if c.startswith("CALL ")], next(c[len("WORDS "):] for c in lines if c.startswith("WORDS "))

    def states(self) -> tuple:
        return (("ROLLBACK_COMPLETE", WAY_ROLLED_BACK), ("CREATE_FAILED", self.fill(WAY_OTHER, state="CREATE_FAILED")),
                ("DELETE_FAILED", self.fill(WAY_OTHER, state="DELETE_FAILED")), ("ROLLBACK_FAILED", self.fill(WAY_OTHER, state="ROLLBACK_FAILED")),
                ("CREATE_COMPLETE", self.fill(WAY_OTHER, state="CREATE_COMPLETE")), ("CREATE_IN_PROGRESS", WAY_CHANGING.format(state="CREATE_IN_PROGRESS")),
                ("DELETE_IN_PROGRESS", WAY_CHANGING.format(state="DELETE_IN_PROGRESS")), ("", WAY_UNKNOWN), ("None", WAY_UNKNOWN))

    def test_b1018_the_line_of_status_and_doctor_says_what_a_full_setup_does_for_each_state(self) -> None:
        for stage in ("complete", "deploying", "broken"):
            for state, way in self.states():
                with self.subTest(stage=stage, state=state):
                    calls, words = self.way(state=state, stage=stage)
                    self.assertEqual(calls, [self.LOOK], "one look at the state and no read of the tags")
                    self.assertTrue(words.startswith(self.START), words)
                    self.assertTrue(words.endswith(way + teardown_way(way)), words)
                    self.assertNotIn(TEARDOWN_RUNNER, words, "a teardown leaves a stack that names no bucket")
                    self.assertNotIn("removes the runner. ", words)
                    self.assertNotIn("To remove only the runner", words)
                    self.assertNotIn("names no bucket", words, "the words of a run that read the stack itself")

    def test_b1018_a_look_that_fails_names_what_that_run_does_for_every_state(self) -> None:
        calls, words = self.way(lookfail=THROTTLED)
        self.assertEqual(calls, [self.LOOK])
        self.assertTrue(words.startswith(self.START), words)
        self.assertTrue(words.endswith(WAY_UNKNOWN + TEARDOWN_UNSEEN), words)

    def test_b1018_a_run_that_says_the_standing_sentence_says_the_same_way_without_a_call(self) -> None:
        for state, way in self.states():
            if state == "None":
                continue
            with self.subTest(state=state):
                calls, words = self.way(how="standing", known=state)
                self.assertEqual(calls, [], "the state is the one the run's own look left")
                self.assertTrue(words.startswith(self.START), words)
                self.assertTrue(words.endswith(way + teardown_way(way)), words)
                self.assertNotIn(TEARDOWN_RUNNER, words)

    def test_b1018_a_runner_that_names_its_bucket_keeps_its_way_out(self) -> None:
        # regression: passes before the change
        for how in ("words", "standing"):
            for state in ("CREATE_COMPLETE", "ROLLBACK_COMPLETE", "DELETE_FAILED"):
                with self.subTest(how=how, state=state):
                    calls, words = self.way(how=how, state=state, known=state, bucket="hamh-setup-210987654321-us-east-1")
                    self.assertEqual(calls, [])
                    self.assertTrue(words.startswith(f"the runner stack {RUNNER} is still installed in account 210987654321 (bucket hamh-setup-210987654321-us-east-1)."), words)
                    self.assertTrue(words.endswith(OLD_WAY), words)

    def test_b1018_a_stage_that_is_not_deployed_keeps_its_way_out_for_a_stack_without_a_bucket(self) -> None:
        # There ./setup.sh --full installs a runner: it deletes a stack that rolled back and makes it again. Issue 1048: the way out keeps that run and
        # no longer says that a teardown removes the runner: it says what a teardown does with a stack that names no bucket
        for stage in ("none", "partial", ""):
            for how in ("words", "standing"):
                with self.subTest(stage=stage, how=how):
                    calls, words = self.way(how=how, state="CREATE_FAILED", known="CREATE_FAILED" if how == "standing" else "", stage=stage)
                    self.assertTrue(words.startswith(self.START), words)
                    self.assertTrue(words.endswith(NOT_DEPLOYED_BARE + " ./setup.sh --teardown removes what exists of the stage and leaves this stack."), words)
                    self.assertNotIn(TEARDOWN_RUNNER, words)


class BareCase(HelperCase):
    """`rn_runner_bare` and `rn_bare_text` with a stand-in for setup's call function."""

    def bare(self, known: str = "", state: str = "", tags: str = "", tagfail: str = "", lookfail: str = "", exists: str = "1", bucket: str = "", keep: str = "0"):
        return self.sh(BARE_SNIPPET, "lib", "runner", KNOWN=known, STATE=state, TAGSOUT=tags, TAGFAIL=tagfail, LOOKFAIL=lookfail, EXISTS=exists, BUCKET=bucket,
                       KEEP=keep, DELFAIL="", OWN_ACCOUNT=self.ACCOUNT, OWN_REGION=self.REGION)

    def test_b1018_only_rollback_complete_with_setups_tag_is_marked_for_the_delete(self) -> None:
        for label, tags in (("the tag first", OWN_TAGS), ("the tag last", "managed-by\tsetup.sh\nproject\thyperscale-agent-meta-harness"),
                            ("a third tag between the two", "project\thyperscale-agent-meta-harness\nstage\tshared\nmanaged-by\tsetup.sh")):
            with self.subTest(tags=label):
                p = self.bare(known="ROLLBACK_COMPLETE", tags=tags)
                self.assertEqual(p.stdout.splitlines()[0], "RETURNED 0 bare=ROLLBACK_COMPLETE act=delete tags=own", p.stdout + p.stderr)
                self.assertIn("It carries setup's tag, so it is deleted once the client is in place", p.stdout)
                self.assertEqual(p.stderr.count("CALL "), 1, "one call, the read of the tags")
                self.assertEqual(p.stderr.count(TAG_CALL), 1, p.stderr)

    def test_b1018_one_of_setups_two_tags_leaves_the_stack_named(self) -> None:
        # the pair the install writes: the project tag alone, or beside a managed-by tag that is not setup's, is not setup's own stack
        for label, tags in (("the project tag alone", "project\thyperscale-agent-meta-harness"),
                            ("managed-by of another value", "project\thyperscale-agent-meta-harness\nmanaged-by\tsomething-else"),
                            ("managed-by with a longer value", "project\thyperscale-agent-meta-harness\nmanaged-by\tsetup.sh.old"),
                            ("managed-by with a shorter value", "managed-by\tsetup\nproject\thyperscale-agent-meta-harness"),
                            ("another key", "project\thyperscale-agent-meta-harness\nManaged-By\tsetup.sh"),
                            ("the value of another key", "project\thyperscale-agent-meta-harness\nowner\tmanaged-by\nname\tsetup.sh")):
            with self.subTest(tags=label):
                p = self.bare(known="ROLLBACK_COMPLETE", tags=tags)
                self.assertEqual(p.stdout.splitlines()[0], "RETURNED 0 bare=ROLLBACK_COMPLETE act=named tags=half", p.stdout + p.stderr)
                self.assertIn("It carries the tag project=hyperscale-agent-meta-harness without the tag managed-by=setup.sh that setup writes beside it, so "
                              + NOTHING, p.stdout)
                self.assertNotIn("is deleted once", p.stdout)
                self.assertNotIn("It does not carry setup's tag", p.stdout)
                self.assertEqual(p.stderr.count("CALL "), 1, "one call, the read of the tags: the second tag costs no further call")
                self.assertEqual(p.stderr.count(TAG_CALL), 1, p.stderr)

    def test_b1018_any_other_answer_of_the_tags_leaves_the_stack_named(self) -> None:
        for label, tags in (("no tag", ""), ("None", "None"), ("another project", "project\tsomething-else\nmanaged-by\tsetup.sh"),
                            ("a longer value", "project\thyperscale-agent-meta-harness-2"), ("another key", "Project\thyperscale-agent-meta-harness"),
                            ("the value of another key", "owner\tproject\nname\thyperscale-agent-meta-harness"),
                            ("no tab", "project hyperscale-agent-meta-harness"), ("only managed-by", "managed-by\tsetup.sh")):
            with self.subTest(tags=label):
                p = self.bare(known="ROLLBACK_COMPLETE", tags=tags)
                self.assertEqual(p.stdout.splitlines()[0], "RETURNED 0 bare=ROLLBACK_COMPLETE act=named tags=other", p.stdout + p.stderr)
                self.assertIn("It does not carry setup's tag project=hyperscale-agent-meta-harness, so " + NOTHING, p.stdout)
                self.assertNotIn("is deleted once", p.stdout)
        with self.subTest(tags="refused"):
            p = self.bare(known="ROLLBACK_COMPLETE", tags=OWN_TAGS, tagfail=THROTTLED)
            self.assertEqual(p.stdout.splitlines()[0], "RETURNED 0 bare=ROLLBACK_COMPLETE act=named tags=unread", p.stdout + p.stderr)
            self.assertIn("Setup could not read its tags, so " + NOTHING, p.stdout)
            self.assertNotIn("is deleted once", p.stdout)

    def test_b1018_every_other_state_is_named_or_left_alone_and_its_tags_are_not_read(self) -> None:
        for state, act, words in (("CREATE_FAILED", "named", "it can still hold what that create made"),
                                  ("DELETE_FAILED", "named", "it can still hold resources"),
                                  ("ROLLBACK_FAILED", "named", "it has no SetupBucket output"),
                                  ("UPDATE_ROLLBACK_COMPLETE", "named", "it has no SetupBucket output"),
                                  ("CREATE_COMPLETE", "named", "it has no SetupBucket output"),
                                  ("CREATE_IN_PROGRESS", "changing", "something is changing it right now"),
                                  ("ROLLBACK_IN_PROGRESS", "changing", "something is changing it right now"),
                                  ("DELETE_IN_PROGRESS", "changing", "something is changing it right now"),
                                  ("UPDATE_ROLLBACK_COMPLETE_CLEANUP_IN_PROGRESS", "changing", "something is changing it right now")):
            with self.subTest(state=state):
                p = self.bare(known=state, tags=OWN_TAGS)
                self.assertEqual(p.stdout.splitlines()[0], f"RETURNED 0 bare={state} act={act} tags=", p.stdout + p.stderr)
                self.assertIn(f"The stack {RUNNER} is {state} and names no bucket: ", p.stdout)
                self.assertIn(words, p.stdout)
                self.assertIn(NOTHING, p.stdout)
                self.assertEqual(p.stderr.count("CALL "), 0, "the state was known and the tags decide nothing")

    def test_b1018_a_stack_that_is_no_bare_stack_returns_1_without_a_call(self) -> None:
        for label, kw in (("no stack", {"exists": "0"}), ("--keep-runner", {"keep": "1"}), ("names its bucket", {"bucket": "hamh-setup-1-us-east-1"}),
                          ("REVIEW_IN_PROGRESS", {"known": "REVIEW_IN_PROGRESS"})):
            with self.subTest(case=label):
                p = self.bare(**{"known": "ROLLBACK_COMPLETE", "tags": OWN_TAGS, **kw})
                self.assertEqual(p.stdout, "RETURNED 1 bare= act= tags=\n", p.stdout + p.stderr)
                self.assertEqual(p.stderr.count("CALL "), 0)

    def test_b1018_a_state_that_was_not_looked_at_yet_is_looked_at_once(self) -> None:
        p = self.bare(known="", state="CREATE_FAILED")
        self.assertEqual(p.stdout.splitlines()[0], "RETURNED 0 bare=CREATE_FAILED act=named tags=", p.stdout + p.stderr)
        self.assertEqual(p.stderr.count("CALL "), 1, "one look at the state")
        p = self.bare(known="", state="ROLLBACK_COMPLETE", tags=OWN_TAGS)
        self.assertEqual(p.stdout.splitlines()[0], "RETURNED 0 bare=ROLLBACK_COMPLETE act=delete tags=own", p.stdout + p.stderr)
        self.assertEqual(p.stderr.count("CALL "), 2, "the look and the read of the tags")
        for gone in ("", "None"):
            with self.subTest(answer=gone):
                p = self.bare(known="", state=gone)
                self.assertEqual(p.stdout, "RETURNED 1 bare= act= tags=\n", "a stack that is gone at the look is nothing to name\n" + p.stdout + p.stderr)

    def test_b1018_a_look_that_fails_ends_the_run_with_exit_1(self) -> None:
        p = self.bare(known="", lookfail=THROTTLED)
        self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
        self.assertIn(f"could not look at the stack {RUNNER}: {THROTTLED}", p.stdout + p.stderr)
        self.assertNotIn("RETURNED", p.stdout)


class RemoveCase(HelperCase):
    """`rn_remove` for the stack that `rn_runner_bare` marked for the delete, with a stand-in for setup's call function."""

    DELETE = f"CALL cloudformation delete-stack --stack-name {RUNNER}"

    def remove(self, state: str = "ROLLBACK_COMPLETE", act: str = "delete", bucket: str = "", lookfail: str = "", delfail: str = "", waitfail: str = ""):
        return self.sh(REMOVE_SNIPPET, "lib", "runner", KNOWN="ROLLBACK_COMPLETE", STATE=state, ACT=act, TAGSOUT="", TAGFAIL="", LOOKFAIL=lookfail, EXISTS="1",
                       BUCKET=bucket, KEEP="0", DELFAIL=delfail, WAITFAIL=waitfail, OWN_ACCOUNT=self.ACCOUNT, OWN_REGION=self.REGION)

    def prepare(self, mode: str, state: str = "ROLLBACK_COMPLETE", delfail: str = "", waitfail: str = ""):
        return self.sh(PREPARE_SNIPPET, "lib", "runner", MODE=mode, KNOWN=state, STATE=state, TAGSOUT="", TAGFAIL="", LOOKFAIL="", EXISTS="1", BUCKET="",
                       KEEP="0", DELFAIL=delfail, WAITFAIL=waitfail, OWN_ACCOUNT=self.ACCOUNT, OWN_REGION=self.REGION)

    def test_b1018_the_stack_is_deleted_with_one_plain_call_and_no_bucket_step(self) -> None:
        p = self.remove()
        self.assertEqual(p.stdout.splitlines()[-1], "RETURNED 0 exists=0 left=0", p.stdout + p.stderr)
        self.assertIn(DELETING, p.stdout + p.stderr)
        self.assertIn(f"the stack {RUNNER} is deleted", p.stdout + p.stderr)
        calls = [line for line in p.stderr.splitlines() if line.startswith("CALL ")]
        self.assertEqual([c for c in calls if c.startswith(self.DELETE)], [self.DELETE], "one delete-stack call without a role")
        self.assertEqual(sum(1 for c in calls if c.startswith("CALL cloudformation wait stack-delete-complete")), 1)
        self.assertEqual([c for c in calls if c.startswith("CALL s3")], [], "no bucket step")
        self.assertLess(calls.index(next(c for c in calls if "Stacks[0].StackStatus" in c)), calls.index(self.DELETE), "the look comes before the delete")

    def test_b1018_a_stack_that_is_no_longer_rolled_back_at_the_look_is_not_deleted(self) -> None:
        for state in ("CREATE_FAILED", "CREATE_COMPLETE", "CREATE_IN_PROGRESS", "DELETE_FAILED", "", "None"):
            with self.subTest(state=state):
                p = self.remove(state=state)
                self.assertEqual(p.stdout.splitlines()[-1], "RETURNED 2 exists=1 left=0", p.stdout + p.stderr)
                self.assertNotIn(self.DELETE, p.stderr)
                self.assertIn(f"the stack {RUNNER} is not deleted: it was ROLLBACK_COMPLETE when this run read it", p.stdout + p.stderr)
                self.assertNotIn("RETAINED", p.stdout + p.stderr)

    def test_b1018_a_look_before_the_delete_that_fails_deletes_nothing(self) -> None:
        p = self.remove(lookfail=THROTTLED)
        self.assertEqual(p.stdout.splitlines()[-1], "RETURNED 2 exists=1 left=0", p.stdout + p.stderr)
        self.assertNotIn(self.DELETE, p.stderr)

    REFUSED = "An error occurred (AccessDenied) when calling the DeleteStack operation: not allowed"
    WAITED = "Waiter StackDeleteComplete failed: Waiter encountered a terminal failure state"

    def test_b1018_a_delete_that_cloudformation_refuses_is_named_retained_and_the_run_goes_on(self) -> None:
        for label, kw, why in (("the delete is refused", {"delfail": self.REFUSED}, f"the stack could not be deleted: {self.REFUSED}"),
                               ("the delete does not finish", {"waitfail": self.WAITED}, f"the stack did not finish deleting: {self.WAITED}")):
            with self.subTest(case=label):
                p = self.remove(**kw)
                self.assertEqual(p.returncode, 0, "the run does not end here\n" + p.stdout + p.stderr)
                self.assertEqual(p.stdout.splitlines()[-1], "RETURNED 1 exists=1 left=1", p.stdout + p.stderr)
                self.assertEqual(p.stdout.count(f"RETAINED stack {RUNNER}: {why}\n"), 1, p.stdout + p.stderr)
                self.assertEqual(p.stdout.count(f"      You can remove the stack yourself (account {self.ACCOUNT}, Region {self.REGION}) with: "
                                                f"aws cloudformation delete-stack --stack-name {RUNNER}\n"), 1, p.stdout + p.stderr)
                self.assertNotIn(f"the stack {RUNNER} is deleted", p.stdout + p.stderr)
                self.assertNotIn("could not delete the stack", p.stdout + p.stderr, "the sentence that ends the run that installs a runner")
                self.assertEqual([c for c in p.stderr.splitlines() if c.startswith("CALL s3")], [], "no bucket step and no look at a bucket")

    def test_b1018_the_run_that_installs_a_runner_still_ends_at_a_refused_delete(self) -> None:
        # regression: passes before the change. Only the caller that installs no runner (`gone`) goes on; the install path keeps its exit 5 and its sentences
        for state in ("ROLLBACK_COMPLETE", "CREATE_FAILED"):
            with self.subTest(state=state, case="refused"):
                p = self.prepare("", state=state, delfail=self.REFUSED)
                self.assertEqual(p.returncode, 5, p.stdout + p.stderr)
                self.assertIn(f"could not delete the stack {RUNNER} that is in {state}: {self.REFUSED}", p.stdout + p.stderr)
                self.assertIn("Delete it in the CloudFormation console, then run setup.sh again.", p.stdout + p.stderr)
                self.assertNotIn("RETURNED", p.stdout)
            with self.subTest(state=state, case="does not finish"):
                p = self.prepare("", state=state, waitfail=self.WAITED)
                self.assertEqual(p.returncode, 5, p.stdout + p.stderr)
                self.assertIn(f"the stack {RUNNER} did not finish deleting: {self.WAITED}", p.stdout + p.stderr)
                self.assertIn("Look at it in the CloudFormation console, then run setup.sh again.", p.stdout + p.stderr)
                self.assertNotIn("RETURNED", p.stdout)
        p = self.prepare("")
        self.assertEqual(p.stdout.splitlines()[-1], "RETURNED 0 why=[]", "a delete that works returns 0 on both ways\n" + p.stdout + p.stderr)
        self.assertIn("so it is deleted and made again ...", p.stdout)

    def test_b1018_the_install_path_says_what_is_true_of_a_stack_whose_create_failed(self) -> None:
        # wording only: a stack in ROLLBACK_COMPLETE holds nothing (CloudFormation removed what the create made); one in CREATE_FAILED can still hold
        # what its create made, as the operating guide's table says. What the install path does is unchanged: one delete, one wait, then the stack is made.
        calls = [f"CALL cloudformation describe-stacks --stack-name {RUNNER} --query Stacks[0].StackStatus --output text",
                 f"CALL cloudformation delete-stack --stack-name {RUNNER}", f"CALL cloudformation wait stack-delete-complete --stack-name {RUNNER}"]
        p = self.prepare("", state="CREATE_FAILED")
        self.assertEqual(p.stdout.splitlines()[-1], "RETURNED 0 why=[]", p.stdout + p.stderr)
        self.assertIn(f"The stack {RUNNER} is in CREATE_FAILED (an earlier create did not finish). It can still hold what that create made, so it is "
                      "deleted with what it holds and made again ...", p.stdout)
        self.assertNotIn("It holds nothing", p.stdout)
        self.assertEqual([c for c in p.stderr.splitlines() if c.startswith("CALL ")], calls, "the same calls as before")
        p = self.prepare("", state="ROLLBACK_COMPLETE")
        self.assertEqual(p.stdout.splitlines()[-1], "RETURNED 0 why=[]", p.stdout + p.stderr)
        self.assertIn(f"The stack {RUNNER} is in ROLLBACK_COMPLETE (an earlier create did not finish). It holds nothing, so it is deleted and made again ...",
                      p.stdout)
        self.assertEqual([c for c in p.stderr.splitlines() if c.startswith("CALL ")], calls)

    def test_b1018_the_run_that_installs_no_runner_gets_the_reason_back(self) -> None:
        p = self.prepare("gone", delfail=self.REFUSED)
        self.assertEqual((p.returncode, p.stdout.splitlines()[-1]), (0, f"RETURNED 1 why=[the stack could not be deleted: {self.REFUSED}]"), p.stdout + p.stderr)
        p = self.prepare("gone", waitfail=self.WAITED)
        self.assertEqual((p.returncode, p.stdout.splitlines()[-1]), (0, f"RETURNED 1 why=[the stack did not finish deleting: {self.WAITED}]"), p.stdout + p.stderr)
        p = self.prepare("gone")
        self.assertEqual(p.stdout.splitlines()[-1], "RETURNED 0 why=[]", p.stdout + p.stderr)
        self.assertNotIn("and made again", p.stdout)

    def test_b1018_a_stack_that_is_not_marked_goes_the_way_of_a_runner_with_a_bucket(self) -> None:
        # only the mark of rn_runner_bare opens the delete without a bucket step: a runner that names its bucket takes the removal it always took
        p = self.remove(act="", bucket="hamh-setup-1-us-east-1")
        self.assertIn(f"Removing the runner stack {RUNNER} and its bucket hamh-setup-1-us-east-1 ...", p.stdout + p.stderr)
        self.assertNotIn(DELETING, p.stdout + p.stderr)
        p = self.remove(act="delete", bucket="hamh-setup-1-us-east-1")
        self.assertIn(f"Removing the runner stack {RUNNER} and its bucket hamh-setup-1-us-east-1 ...", p.stdout + p.stderr)
        self.assertNotIn(DELETING, p.stdout + p.stderr)

    def test_b1018_a_stack_without_a_bucket_that_is_not_marked_is_never_deleted_by_this_way(self) -> None:
        # the delete without a bucket step needs the mark of the read: a stack without a bucket and without the mark does not get it
        p = self.remove(act="")
        self.assertNotIn(DELETING, p.stdout + p.stderr)
        self.assertNotIn(f"the stack {RUNNER} is deleted", p.stdout + p.stderr)
        self.assertNotIn(self.DELETE, p.stderr, "no delete-stack call")
        self.assertNotIn("exists=0", p.stdout)


if __name__ == "__main__":
    unittest.main()
