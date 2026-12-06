"""A stack of the stage that an interrupted deploy left in REVIEW_IN_PROGRESS, driven without a terminal against the stand-in AWS CLI.

The stage's stacks (`hamh-direct-*`) are deployed with a change set that is made and then executed. A change set for a new stack makes the stack
at once, in the state REVIEW_IN_PROGRESS, without a template and without a resource, and the stack stays so until a change set of it is executed. A
deploy that ends between its two steps can leave a stage stack so, and nothing changes it by itself. The tool that deploys the stage reads such a
stack as one that does not exist yet and makes it with its next deploy.

Before this change every reader of the stage took the state for a stack that is being changed, because its name ends in _IN_PROGRESS:

- `./setup.sh --status` read the stage as deploying (exit 6) and `./setup.sh --doctor` failed its stage check with "is being changed right now";
- `./setup.sh --teardown` ended with exit 7 and the advice to wait for the change to finish;
- the wait after an interrupted build looked its whole count (120 looks, 15 seconds apart) and ended with exit 6;
- a full setup and an update without such a wait ended with exit 7 and "Wait until it has finished".

All of it for ever. These cases pin what they do now:

- a stage stack in that state that holds no resource is read as a stack that is not made yet. The read is the one of the runner stack
  (`rn_stack_in_review`): the count of the stack's resources, where the whole answer 0 is the one answer read as empty. Status and doctor name the
  stack in one line and read the stage by its other stacks; teardown names it in its plan and deletes it with its own call, like every stack of
  the stage; a full setup and an update go on, their plan names it and their deploy makes it; the wait does not look for it (`LeftEmpty...Case`);
- a stage stack in that state that holds a resource, or whose resources cannot be read, is never treated as empty: status and doctor say what
  they read; teardown, the full setup and the update end at once, with exit 7 (a resource) or exit 1 (not readable), and change nothing
  (`NotEmptyCase`);
- every other state keeps what it had on every route (`UnchangedCase`);
- for teardown a stack is the stage's by its tags, in this state as in every other, and one more stack is: a stack that has the exact name of one
  of the nine stacks of the stage, stands in REVIEW_IN_PROGRESS and shows no tag at all. That is the shape the service shows: a run in a test
  account on 2026-11-30 made a change set for a new stack with tags and did not execute it, and the stack showed no tag. A stack of such a name
  that shows other tags, and a stack of another name, stay another's: kept, named, never read for what they hold and never deleted
  (`LeftBareTeardownCase`, `TeardownReadCase`).

The stand-in plays the state as that run showed it: a stack that a test seeds with the status alone has no output, shows no tag, stays in the
state at every look and holds no resource, and one delete call for it is taken and the stack is gone by its name at once. `StageReadCase`, `TeardownBusyCase` and `TeardownReadCase` play, at the level of the helper, the answers
that the stand-in account does not give. No test here waits: the pause between two looks is 0 seconds and `HAMH_SETUP_STACK_LOOKS` is 3.
"""

from __future__ import annotations

import subprocess  # nosec B404: a test starts the stand-in AWS CLI with an argument list, never a shell
import unittest

import setup_fake_aws
from setup_full_support import is_mutating
from setup_waits import limit
from test_setup_full_units import HelperCase
from test_setup_update_runner import RunnerUpdateBase

NETWORK = "hamh-direct-network"
REPORTS = "hamh-direct-reports"  # a name with the stage's prefix that the stand-in stage does not deploy and that is none of the nine
SECURITY = "hamh-direct-security"  # one of the nine stacks of the stage; the three-stack stage of the stand-in does not deploy it
NINE = ("network", "security", "data", "packages", "control", "orchestration", "runtimes", "delivery", "observability")
OTHER_NAMES = ("other-app-network", "hamh-directory-data", "hamh-prod-network", "hamh-direct")  # no name of this stage
OTHER_TAGS = ({"owner": "somebody-else"}, {"project": setup_fake_aws.PROJECT_TAGS["project"]}, {"stage": setup_fake_aws.PROJECT_TAGS["stage"]})
LEFT_RESOURCE = [{"logical": "LeftBucket", "type": "AWS::S3::Bucket", "id": "left-by-something-else"}]
LEFT_QUEUE = [{"logical": "LeftQueue", "type": "AWS::SQS::Queue", "id": "left-queue-of-something-else"}]
# what teardown stops before it deletes the stage's stacks: a rule it would disable, and a state machine whose executions it would list and stop
LEFT_RULE = [{"logical": "LeftRule", "type": "AWS::Events::Rule", "id": "left-rule-of-something-else"}]
LEFT_MACHINE = [{"logical": "LeftMachine", "type": "AWS::StepFunctions::StateMachine",
                 "id": f"arn:aws:states:us-east-1:{setup_fake_aws.ACCOUNT}:stateMachine:left-machine-of-something-else"}]
OBSERVABILITY = "hamh-direct-observability"  # the last of the nine in the order of a deploy: no stack imports what it exports
STAGE_RULE = "hamh-direct-run-ended"  # the EventBridge rule of the stage of nine stacks, which its orchestration stack lists
STOPPING = "Stopping what is running"
# an AgentCore runtime of the account with the stage's name prefix that no stack of the stage lists and that carries no tag
LEFT_RUNTIME_ID = "hamh_direct_left_by_something_else-abcde00000"
LEFT_RUNTIME_ARN = f"arn:aws:bedrock-agentcore:us-east-1:{setup_fake_aws.ACCOUNT}:runtime/{LEFT_RUNTIME_ID}"
OLD_RUNNER = setup_fake_aws.leg("hamh-setup-runner")
# the twin of the runner stack's warning: the confirmed plan named a stack of the stage for deletion, and the delete pass finds a stack of that
# name that is not the stage's any more; its kept: line follows in the result
NOT_AS_PLANNED = "is not deleted, though the plan named it for deletion"
CHANGED_LEFT = ("The stack {name} " + NOT_AS_PLANNED + ": it is no longer in REVIEW_IN_PROGRESS without a tag, as the plan saw it (it is {state} "
                "now). Its kept: line below says why it is left alone.")
# the same warning for a stack that still stands in the state the plan saw: it is not the plan's stack because it shows a tag by now
CHANGED_LEFT_TAG = ("The stack {name} " + NOT_AS_PLANNED + ": it is no longer in REVIEW_IN_PROGRESS without a tag, as the plan saw it (it is "
                    "REVIEW_IN_PROGRESS and shows a tag now). Its kept: line below says why it is left alone.")
CHANGED_TAGS = ("The stack {name} " + NOT_AS_PLANNED + ": it no longer shows the tags project=" + setup_fake_aws.PROJECT_TAGS["project"]
                + " and stage=direct, as the plan saw it (it is {state} now). Its kept: line below says why it is left alone.")
CHANGED_UNREAD = ("The stack {name} " + NOT_AS_PLANNED + ": its tags could not be read after the plan was confirmed. Its kept: line below says "
                  "so.")
KEPT_UNREAD = "kept: stack {name} was not touched (its tags could not be read)"
TAGS_DENIED = "An error occurred (AccessDenied) when calling the DescribeStacks operation: this identity may not describe the stack"
# the row of a left stack whose delete call was taken and that is still there at the last read
STARTED_ROW = ("stack {name} ({state}): its delete was started and had not finished in the time the AWS CLI waits; look at the stack in the "
               f"CloudFormation console (account {setup_fake_aws.ACCOUNT}, Region us-east-1) to see whether it is gone by now")
NOT_FINISHED = "the stack {name} is DELETE_IN_PROGRESS and did not finish deleting in the time the AWS CLI waits"
# the row of such a stack that stands in DELETE_FAILED at the last read: a delete that failed has ended
FAILED_ROW = ("stack {name} (DELETE_FAILED): its delete was started and failed; look at the stack in the CloudFormation console "
              f"(account {setup_fake_aws.ACCOUNT}, Region us-east-1) to see why")
# What teardown says when the read right before a delete call finds that a stack of the plan no longer holds nothing: the warning, and the
# reason that the result gives for the stack
NOT_DELETED = "The stack {name} is not deleted: "
HELD_NOW = "it holds resources now (counted: {count}), and it held none when the plan was made."
UNREAD_NOW = "what it holds could not be read right before its delete ({why}). It held nothing when the plan was made."
WHY_HELD = "it holds resources now (counted: {count}), so it was not deleted"
WHY_UNREAD = "what it holds could not be read right before its delete, so it was not deleted"
# what teardown says when that read finds that the stack is gone: nothing is left of it, and nothing says that it could not be read
GONE_NOW = ("it no longer exists: it was gone at the read right before its delete, and this run made no delete call for it. It held nothing when "
            "the plan was made.")
COULD_NOT_BE_READ = "could not be read right before its delete"
DENIED = "An error occurred (AccessDenied) when calling the ListStackResources operation: this identity may not list the stack's resources"
REFUSED_DELETE = ("An error occurred (ValidationError) when calling the DeleteStack operation: Stack [{name}] cannot be deleted while in status "
                  "REVIEW_IN_PROGRESS")
MADE = "a change set was made for it and has not been executed"
NORMALLY = f"A stack in this state normally holds nothing: {MADE}."
# what --status and --doctor say of a stage stack in this state
LEFT = ("the stack {name} is REVIEW_IN_PROGRESS and holds no resource: " + MADE + " (a deploy that was interrupted leaves a stack so). It is not "
        "counted as a stack of the stage, and nothing is changing it; the next deploy of the stage makes it.")
HOLDS = ("the stack {name} is REVIEW_IN_PROGRESS and holds resources (counted: {count}). " + NORMALLY + " Look at the stack in the CloudFormation "
         "console (account {account}, Region {region}) to see what it holds.")
UNREAD = ("the stack {name} is REVIEW_IN_PROGRESS, and setup could not read what it holds: {why}. " + NORMALLY + " Check that your credentials may "
          "call cloudformation:ListStackResources, or look at the stack in the CloudFormation console (account {account}, Region {region}).")
UNCLEAR = ("the stack {name} is REVIEW_IN_PROGRESS, and setup could not read what it holds: the count of its resources was asked for and the answer "
           "is not one number (the answer: {shown}). " + NORMALLY + " Look at the stack in the CloudFormation console (account {account}, Region "
           "{region}).")
# what they say of it while the deploy lock records a build of the stage that is running
LEFT_RUNNING = ("the stack {name} is REVIEW_IN_PROGRESS and holds no resource: " + MADE + " yet. It is not counted as a stack of the stage; the "
                "deploy that is running now (build {build}) makes it.")
# the note of the plan of a full setup and of an update
PLAN_NOTE = ("note: the stack {name} is REVIEW_IN_PROGRESS and holds no resource (a deploy that was interrupted left it); nothing is changing it, "
             "and the next deploy of the stage makes it")
# the note of the plan for a stack whose name is none of the nine names of the stage's stacks (issue 1048)
PLAN_NOTE_OTHER = ("note: the stack {name} is REVIEW_IN_PROGRESS and holds no resource; its name is not the name of a stack of the stage, so no "
                   "deploy of the stage makes it, and teardown does not remove it while it stands in this state")
# the note of the plan of a run that attaches to a build of its own commit that is running
PLAN_NOTE_RUNNING = "note: the stack {name} is REVIEW_IN_PROGRESS and holds no resource; the build that is running makes it"
# the line of teardown's plan for a stack that shows the stage's tags, and for one that shows no tag (the shape the service shows)
TEARDOWN_PLAN = ("stack {name} (REVIEW_IN_PROGRESS: it holds no resource; a deploy that was interrupted left it, and nothing is changing it)")
TEARDOWN_PLAN_BARE = ("stack {name} (REVIEW_IN_PROGRESS: it holds no resource and shows no tag; a deploy that was interrupted left it, and nothing "
                      "is changing it)")
# what teardown says of a stack with the stage's name that is another's
KEPT = ("kept: stack {name} was not touched (it has the name of a stage stack but not the tags project=" + setup_fake_aws.PROJECT_TAGS["project"]
        + " and stage=" + setup_fake_aws.PROJECT_TAGS["stage"] + ")")
# the sentences of release 5.40 that are not true of a stack in this state
BEING_CHANGED = "is being changed right now"
WAIT_FOR_IT = "Wait until it has finished"
STACK_CHANGE = "a stack change is in progress"
WAIT_FOR_THE_CHANGE = "You wait for the change to finish. You run ./setup.sh --teardown again. Nothing is deleted."
WAITING = "Waiting for the stack"
STILL_AFTER = "after the build of your earlier setup ended"
# `pf_stage` with a stand-in for setup's call function: every call is printed, the list of the stage's stacks answers LISTING and the read of what
# a stack holds answers ANSWER (OTHER_ANSWER for the stack OTHER_STACK), or is refused with REFUSED.
STAGE_SNIPPET = r'''
say() { printf '%s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_ERR=""
  AWS_RC=0
  case "$1 $2" in
    "cloudformation list-stacks") AWS_OUT=$LISTING ;;
    "cloudformation list-stack-resources")
      if [ -n "$REFUSED" ]; then AWS_OUT=""; AWS_ERR=$REFUSED; AWS_RC=254; return 254; fi
      AWS_OUT=$ANSWER
      [ "$4" != "$OTHER_STACK" ] || AWS_OUT=$OTHER_ANSWER ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
pf_deploy_record() { return 0; }
pf_control_endpoint() { CTRL_ENDPOINT=""; }
pf_bootstrap_version() { BOOT_VERSION=""; }
pf_legacy() { LEGACY_STATE=none; }
rn_describe() { :; }
STAGE=direct
ACCOUNT=$B1010_ACCOUNT
REGION=$B1010_REGION
pf_stage
printf 'STATE %s\n' "$STAGE_STATE"
printf 'BAD %s\n' "$STAGE_BAD"
printf 'LEFT %s\n' "$STAGE_LEFT"
printf 'REVIEW %s\n' "$STAGE_REVIEW"
printf 'WORDS %s\n' "$STAGE_REVIEW_WORDS"
printf 'STACKS-BEGIN\n%s\nSTACKS-END\n' "$STAGE_STACKS"
[ -z "$END" ] || pf_stage_review_end
printf 'WENT-ON\n'
'''


def tag_read(name: str) -> list:
    """Teardown's read of the tags a stack shows."""
    return ["cloudformation", "describe-stacks", "--stack-name", name, "--query", "Stacks[0].Tags[].[Key,Value]", "--output", "text"]


def read_call(name: str) -> list:
    """The one read of what a stack holds, with the arguments of the read of the runner stack."""
    return ["cloudformation", "list-stack-resources", "--stack-name", name, "--query", "length(StackResourceSummaries)", "--output", "text"]


class StageBase(RunnerUpdateBase):
    """An account of the stand-in, one stage stack seeded in a state, then the command under test."""

    STATUS = ("--status", "--profile", "work", "--region", "us-east-1")
    DOCTOR = ("--doctor", "--profile", "work", "--region", "us-east-1")
    TEAR = ("--teardown", "--profile", "work", "--region", "us-east-1", "--yes", "--acknowledge-teardown", "--account-id", setup_fake_aws.ACCOUNT)

    def setUp(self) -> None:
        super().setUp()
        self.mark = 0

    def seed(self, name: str = NETWORK, status: str = "REVIEW_IN_PROGRESS", tags=None, **kw) -> None:
        """A stack with the stage's name in a state. `tags` None plays what the service shows: no tag for a stack in REVIEW_IN_PROGRESS (a run in a
        test account showed that such a stack shows none, also when its change set was made with tags) and the stage's tags in every other state.
        True puts the stage's tags on the stack, False none, and a dict those tags. Seeded with the state alone the stack has no output and no
        resource and stays in the state at every look."""
        if tags is None:
            tags = status != "REVIEW_IN_PROGRESS"
        shown = dict(tags) if isinstance(tags, dict) else (dict(setup_fake_aws.PROJECT_TAGS) if tags else {})
        w = self.open_world()
        w.w["stacks"][name] = {"outputs": {}, "tags": shown, "status": status, **kw}
        w.save()
        self.mark = len(self.calls())

    def unseed(self, name: str = NETWORK) -> None:
        w = self.open_world()
        w.w["stacks"].pop(name, None)
        w.save()

    @staticmethod
    def flat_all(p) -> str:
        """Everything the run printed, as one line of single spaces."""
        return " ".join((p.stdout + p.stderr).split())

    def later(self, *words: str) -> list:
        """The calls since the stack was seeded that begin with `words`."""
        return [c for c in self.normalized_calls()[self.mark:] if c[: len(words)] == list(words)]

    def changes(self) -> list:
        """The calls since the stack was seeded that change something in the account."""
        return [c for c in self.calls()[self.mark:] if is_mutating(c)]

    def state_of(self, name: str = NETWORK):
        return (self.world()["stacks"].get(name) or {}).get("status")

    def assert_read_once(self, name: str = NETWORK) -> None:
        """One read of what the stack holds since it was seeded, with the arguments of the read of the runner stack. (Teardown also lists the resources of
        every stack of the stage for its plan, with another query; that list is not this read.)"""
        counts = [c for c in self.later("cloudformation", "list-stack-resources") if "length(StackResourceSummaries)" in c]
        self.assertEqual(counts, [read_call(name)], "one read of the count, of this stack and with these arguments")

    def assert_read_at_the_plan_and_at_the_delete(self, name: str = NETWORK) -> None:
        """Two reads of what a stack holds since it was seeded, both of this stack: the one before the plan, and one more that is the call
        right before the delete call of the stack. No other read of a count is made: the whole list of such reads is these two."""
        self.assertEqual(self.count_reads(), [read_call(name)] * 2, "two reads of a count, both of this stack and with these arguments, and no other")
        calls = self.normalized_calls()[self.mark:]
        at = calls.index(["cloudformation", "delete-stack", "--stack-name", name])
        self.assertEqual(calls[at - 1], read_call(name), "the second read is the call right before the delete call")

    def count_reads(self) -> list:
        """The reads of what a stack holds since the last seed (the count of its resources)."""
        return [c for c in self.later("cloudformation", "list-stack-resources") if "length(StackResourceSummaries)" in c]

    def assert_no_delete_call(self) -> None:
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "this command makes no delete-stack call")

    def assert_not_called_a_change(self, said: str) -> None:
        for untrue in (BEING_CHANGED, WAIT_FOR_IT, STACK_CHANGE, "You wait for the change to finish", WAITING, STILL_AFTER, "being changed:"):
            self.assertNotIn(untrue, said, "nothing is changing a stack in this state")

    def lines_but(self, p, label: str) -> list:
        return [line for line in p.stdout.splitlines() if not line.startswith(label)]

    def labelled(self, p, label: str) -> list:
        return [line[len(label):] for line in p.stdout.splitlines() if line.startswith(label)]

    def interrupted_first_deploy(self) -> None:
        """A first full setup whose build ended while it deployed the stage: the deploy lock keeps the build with the mark of an interrupted deploy."""
        self.set_scenario(build={"final": "TIMED_OUT", "result": "none", "failed_phase": "deploy"})
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertEqual(self.lock_fields().get("mark"), "deploy-interrupted", "TRIGGER PRESENT: the lock records a build that ended mid-deploy")
        self.set_scenario(build={})


class LeftEmptyStatusCase(StageBase):
    """The stack holds no resource: status and doctor name it in one line and read the stage by its other stacks."""

    def read_names_it(self, command: tuple, label: str, name: str) -> None:
        """With the stack seeded the command prints one more line, the stack's; every other line and the exit code are those of the same command
        without the stack; nothing is changed, no delete call is made, and what the stack holds is read once."""
        before = self.run_full(*command)
        self.seed(name)
        p = self.run_full(*command)
        self.assertEqual(self.labelled(p, label), [LEFT.format(name=name)], self.out(p))
        self.assertEqual(self.lines_but(p, label), before.stdout.splitlines(), "every other line is that of the same command without the stack")
        self.assertEqual(p.returncode, before.returncode, "and so is the exit code:\n" + self.out(p))
        self.assert_not_called_a_change(self.flat_all(p))
        self.assert_read_once(name)
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [], "a read changes nothing in the account")
        self.assertEqual(self.state_of(name), "REVIEW_IN_PROGRESS", "the stack is as it was")

    def test_b1010_status_reads_a_stage_whose_only_stack_was_left_so_as_not_deployed(self) -> None:
        self.seed()
        p = self.run_full(*self.STATUS)
        self.assertIn("REVIEW_IN_PROGRESS", p.stdout, "TRIGGER PRESENT: the status names the stack that was left")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("STATUS stage=direct state=not-deployed ", p.stdout)
        self.assertIn("  stage:    no stack of the stage exists\n", p.stdout)
        self.assertEqual(self.labelled(p, "  left:     "), [LEFT.format(name=NETWORK)])
        self.assert_not_called_a_change(self.flat_all(p))
        self.assertNotIn("state=deploying", p.stdout)

    def test_b1010_status_of_an_account_with_only_that_stack_is_the_status_without_it_plus_one_line(self) -> None:
        self.read_names_it(self.STATUS, "  left:     ", NETWORK)

    def test_b1010_status_reads_a_deployed_stage_by_its_other_stacks(self) -> None:
        self.deployed()
        self.read_names_it(self.STATUS, "  left:     ", SECURITY)
        p = self.run_full(*self.STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("STATUS stage=direct state=deployed ", p.stdout)
        self.assertIn("  stage:    complete (3 stacks)\n", p.stdout, "the stack that is not made yet is not counted")

    def test_b1010_doctor_names_the_stack_and_keeps_its_other_lines(self) -> None:
        self.read_names_it(self.DOCTOR, "WARN left-stack ", NETWORK)

    def test_b1010_doctor_on_a_deployed_stage_passes_its_stage_check(self) -> None:
        self.deployed()
        self.read_names_it(self.DOCTOR, "WARN left-stack ", SECURITY)
        p = self.run_full(*self.DOCTOR)
        self.assertIn("PASS stage direct is deployed (3 stacks complete)", p.stdout, self.out(p))


class LeftEmptyTeardownCase(StageBase):
    """The stack holds no resource: teardown does not end with exit 7 and does not wait. It names the stack in its plan and deletes it with its own
    call, as it deletes every stack of the stage. The stack is played as the service shows it, with no tag: teardown takes it for the stage's own
    by its exact name, its state and the tags it does not show, and its plan line says that it shows no tag."""

    TAGS = None  # what the service shows for the state
    PLAN = TEARDOWN_PLAN_BARE

    def left(self, name: str = NETWORK) -> None:
        self.seed(name, tags=self.TAGS)

    def test_b1010_teardown_deletes_the_stack_with_its_own_call_and_ends_with_0(self) -> None:
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn("REVIEW_IN_PROGRESS", said, "TRIGGER PRESENT: the teardown met the stack that was left")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_not_called_a_change(said)
        self.assertIn(self.PLAN.format(name=NETWORK), said)
        self.assertEqual(self.later("cloudformation", "delete-stack"), [["cloudformation", "delete-stack", "--stack-name", NETWORK]],
                         "one delete call, for the stage's own stack by its exact name")
        self.assertIsNone(self.state_of(), "the stack is gone")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct ")
        self.assert_read_at_the_plan_and_at_the_delete()

    def test_b1010_teardown_does_not_keep_the_stack_and_does_not_say_that_nothing_is_to_tear_down(self) -> None:
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(tag_read(NETWORK), self.later("cloudformation", "describe-stacks"), "TRIGGER PRESENT: teardown read the tags the stack shows")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn("Nothing to tear down", said)
        self.assertNotIn(f"kept: stack {NETWORK}", said, "the stack is not named as kept")
        self.assertNotIn("it has the name of a stage stack but not the tags", said)
        self.assertIsNone(self.state_of(), "the stack is gone")

    def test_b1010_status_after_the_teardown_names_no_left_stack(self) -> None:
        self.left()
        before = self.run_full(*self.STATUS)
        self.assertEqual(self.labelled(before, "  left:     "), [LEFT.format(name=NETWORK)], "TRIGGER PRESENT: status names the stack that was left")
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        after = self.run_full(*self.STATUS)
        self.assertEqual(self.labelled(after, "  left:     "), [], self.out(after))
        self.assertNotIn("REVIEW_IN_PROGRESS", after.stdout + after.stderr, "nothing of the stack is left to name")
        self.assertEqual(after.returncode, before.returncode, "the status is that of the account without the stack")

    def test_b1010_the_read_comes_before_the_plan_and_the_delete_after_it(self) -> None:
        self.left()
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.normalized_calls()[self.mark:]
        self.assertLess(calls.index(read_call(NETWORK)), calls.index(["cloudformation", "delete-stack", "--stack-name", NETWORK]))
        self.assertLess(p.stdout.index(self.PLAN.format(name=NETWORK)), p.stdout.index(f"Deleting stack {NETWORK}"),
                        "the plan names the stack before anything is deleted")

    def test_b1010_teardown_of_a_deployed_stage_takes_the_stack_with_the_others(self) -> None:
        # the stage of three stacks (network, data, control) and, left beside it, its security stack: it goes in its place of teardown's order
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        self.left(SECURITY)
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_not_called_a_change(self.flat_all(p))
        self.assertIn(self.PLAN.format(name=SECURITY), self.flat_all(p))
        deleted = [c[c.index("--stack-name") + 1] for c in self.later("cloudformation", "delete-stack")]
        self.assertEqual(deleted, ["hamh-direct-control", "hamh-direct-data", SECURITY, NETWORK], "each stack once, in teardown's order")
        self.assertEqual([n for n in self.world()["stacks"] if n.startswith("hamh-direct-") and self.state_of(n) != "DELETE_COMPLETE_RETAINED"], [])
        self.assert_read_at_the_plan_and_at_the_delete(SECURITY)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct ")

    def test_b1010_a_dry_run_names_the_stack_in_its_plan_and_changes_nothing(self) -> None:
        self.left()
        p = self.run_full("--teardown", "--profile", "work", "--region", "us-east-1", "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(self.PLAN.format(name=NETWORK), self.flat_all(p))
        self.assert_not_called_a_change(self.flat_all(p))
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.state_of(), "REVIEW_IN_PROGRESS")

    def test_b1010_a_delete_that_the_service_refuses_is_said_and_the_stack_is_named_as_left(self) -> None:
        # the run in a test account showed that CloudFormation takes a delete call for a stack in this state; should it refuse one, teardown says the
        # service's words
        refused = REFUSED_DELETE.format(name=NETWORK)
        self.set_scenario(faults=[{"match": f"delete-stack --stack-name {NETWORK}", "exit": 254, "stderr": refused}])
        self.left()
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assert_not_called_a_change(said)
        self.assertIn(f"could not delete the stack {NETWORK}: {refused}", said)
        self.assertIn("STACKS LEFT: 1", said)
        self.assertIn(f"stack {NETWORK} (REVIEW_IN_PROGRESS): the delete was refused: {refused}", said, "the list of the stacks that are left names it")
        self.assertEqual(self.state_of(), "REVIEW_IN_PROGRESS", "the stack is as it was")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [["cloudformation", "delete-stack", "--stack-name", NETWORK]],
                         "the one delete call that was refused, and no other")
        self.assertNotIn(f"kept: stack {NETWORK}", said, "a stack that teardown tried to delete is not named as kept")


class LeftEmptyTaggedTeardownCase(LeftEmptyTeardownCase):
    """The same stack with the stage's tags on it. No run has shown a stack in this state with tags; by its tags it is the stage's own, in this state
    as in every other, so teardown reads it and removes it the same way, and its plan line does not say that it shows no tag."""

    TAGS = True
    PLAN = TEARDOWN_PLAN

    def test_b1010_teardown_of_a_deployed_stage_takes_the_stack_with_the_others(self) -> None:
        # with the stage's tags a stack of a name that is none of the nine is the stage's too
        self.set_scenario(stage_deployed=True, bootstrap_present=True, nine_stacks=True)
        self.left(REPORTS)
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_not_called_a_change(self.flat_all(p))
        deleted = [c[c.index("--stack-name") + 1] for c in self.later("cloudformation", "delete-stack")]
        self.assertEqual(deleted[0], REPORTS, "a stack teardown does not know by name goes first, as before")
        self.assertEqual(len(deleted), 10, "and the nine stacks of the stage follow:\n" + "\n".join(deleted))
        self.assertEqual([n for n in self.world()["stacks"] if n.startswith("hamh-direct-") and self.state_of(n) != "DELETE_COMPLETE_RETAINED"], [])


class LeftBareTeardownCase(StageBase):
    """Which stack teardown takes for a stage stack that was left: one with the exact name of one of the nine stacks of the stage, in
    REVIEW_IN_PROGRESS, that shows no tag at all. Every other stack with the stage's name and without its tags is another's, as before: kept, named,
    never read for what it holds and never deleted."""

    def assert_kept(self, p, *names: str) -> str:
        said = self.flat_all(p)
        for name in names:
            self.assertIn(KEPT.format(name=name), said, self.out(p))
            self.assertEqual(self.state_of(name), "REVIEW_IN_PROGRESS", "the stack is as it was")
            self.assertEqual([c for c in self.count_reads() if name in c], [], "what a stack of another holds is not read")
            self.assertEqual([c for c in self.later("cloudformation", "delete-stack") if name in c], [], "and no delete call names it")
        return said

    def test_b1010_a_stack_of_the_name_that_shows_other_tags_is_kept_and_named(self) -> None:
        for tags in OTHER_TAGS:
            with self.subTest(tags=tags):
                self.seed(tags=tags)
                p = self.run_full(*self.TEAR)
                self.assertEqual(p.returncode, 0, self.out(p))
                said = self.assert_kept(p, NETWORK)
                self.assertIn("Nothing to tear down", said)
                self.assertIn(tag_read(NETWORK), self.later("cloudformation", "describe-stacks"), "its tags were read, as before")
                self.assertEqual(self.count_reads(), [], "no stack was read for what it holds")
                self.assert_no_delete_call()
                self.assertEqual(self.changes(), [], "nothing was changed in the account")

    def test_b1010_a_stack_of_another_name_without_a_tag_is_never_read_so(self) -> None:
        # a name with the stage's prefix that is none of the nine is another's without the tags, as before; a name without the prefix is not listed
        for name in OTHER_NAMES:
            self.seed(name)
        self.seed(REPORTS)
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        said = self.assert_kept(p, REPORTS)
        self.assertIn("Nothing to tear down", said)
        self.assertEqual(self.count_reads(), [], "no stack was read for what it holds")
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        for name in OTHER_NAMES:
            self.assertEqual(self.state_of(name), "REVIEW_IN_PROGRESS", "the stack is as it was")
            self.assertEqual([c for c in self.normalized_calls()[self.mark:] if name in c], [], f"no call names {name}")
        for name in OTHER_NAMES[:3]:
            self.assertNotIn(name, said)

    def test_b1010_a_left_stack_is_removed_beside_stacks_of_another_that_stay(self) -> None:
        self.seed(REPORTS)
        self.seed(SECURITY, tags=OTHER_TAGS[0])
        self.seed()
        self.mark = 0
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        said = self.assert_kept(p, REPORTS, SECURITY)
        self.assertIn(TEARDOWN_PLAN_BARE.format(name=NETWORK), said)
        self.assertNotIn(f"stack {REPORTS} (REVIEW_IN_PROGRESS", said, "the plan names only the stage's own")
        self.assertNotIn(f"stack {SECURITY} (REVIEW_IN_PROGRESS", said)
        self.assertEqual(self.count_reads(), [read_call(NETWORK)] * 2, "the reads of what a stack holds are the stage's own: at the plan and at its delete")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [["cloudformation", "delete-stack", "--stack-name", NETWORK]])
        self.assertIsNone(self.state_of(), "the stage's own stack is gone")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct ")

    def test_b1010_each_of_the_nine_names_is_taken_without_a_tag(self) -> None:
        names = [f"hamh-direct-{short}" for short in NINE]
        for name in names:
            self.seed(name)
        self.mark = 0
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 0, self.out(p))
        said = self.flat_all(p)
        for name in names:
            self.assertIn(TEARDOWN_PLAN_BARE.format(name=name), said)
            self.assertIsNone(self.state_of(name), f"{name} is gone")
        self.assertEqual(sorted(c[c.index("--stack-name") + 1] for c in self.later("cloudformation", "delete-stack")), sorted(names), "each once")
        self.assertEqual(sorted(c[c.index("--stack-name") + 1] for c in self.count_reads()), sorted(names * 2),
                         "each read for what it holds at the plan and once more at its delete")
        self.assertNotIn("kept: stack hamh-direct-", said)

    def test_b1010_a_left_stack_under_the_previous_names_is_removed_the_same_way(self) -> None:
        old = setup_fake_aws.leg(NETWORK)
        self.seed(old)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(TEARDOWN_PLAN_BARE.format(name=old), said)
        self.assertEqual(self.later("cloudformation", "delete-stack"), [["cloudformation", "delete-stack", "--stack-name", old]])
        self.assertEqual(self.count_reads(), [read_call(old)] * 2, "read at the plan and once more at its delete")
        self.assertIsNone(self.state_of(old), "the stack is gone")

    def test_b1010_a_stack_with_the_stage_s_tags_that_holds_a_resource_still_ends_teardown_at_once(self) -> None:
        self.seed(tags=True, resources=LEFT_RESOURCE)
        p = self.run_full(*self.TEAR)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn(f"the stack {NETWORK} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", self.flat_all(p))
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [])
        self.assertEqual(self.state_of(), "REVIEW_IN_PROGRESS", "the stack is as it was")


class LeftCountAtTheDeleteCase(StageBase):
    """What a stack of the stage that was left holds is read once more right before its delete call, and only a stack that holds nothing by
    that read is deleted. The confirmed plan names the stack, and by the delete pass it holds a resource, or what it holds cannot be read, while
    its state and its missing tags are as the plan saw them (the stand-in's event fires at the first list of stacks after the look at the deploy
    lock, which is the delete pass's). No delete call names the stack, nothing of it is emptied, teardown says what it found, the result lists the
    stack as left with that reason, and the exit code is 8."""

    def by_its_delete(self, name: str = SECURITY, **event):
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "armed_by": "deploy-lock", "stack_left": name, **event}])
        self.seed(name)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(TEARDOWN_PLAN_BARE.format(name=name), said, "TRIGGER PRESENT: the confirmed plan named the stack: it held nothing then")
        return p, said

    def assert_left_with(self, p, said: str, why: str, name: str = SECURITY) -> None:
        self.assertEqual(self.state_of(name), "REVIEW_IN_PROGRESS", "the stack stands in the state the plan saw")
        self.assertEqual([c for c in self.later("cloudformation", "delete-stack") if name in c], [], "no delete call names the stack")
        self.assertNotIn(f"ok stack {name} deleted", said)
        self.assertNotIn(f"kept: stack {name}", said, "a stack of the plan that teardown did not delete is not named as kept")
        self.assertIn("STACKS LEFT: 1 stack(s) of stage direct could not be deleted:", said)
        self.assertIn(f"stack {name} (REVIEW_IN_PROGRESS): {why}", said, "the result lists the stack as left, with what was found")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct: see the lines above$")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stage_stack_that_holds_a_resource_by_its_delete_is_not_deleted(self) -> None:
        p, said = self.by_its_delete(resources=LEFT_QUEUE)
        self.assert_no_delete_call()
        self.assertEqual((self.world()["stacks"].get(SECURITY) or {}).get("resources"), LEFT_QUEUE, "TRIGGER PRESENT: the stack holds a resource now")
        self.assertEqual(self.count_reads(), [read_call(SECURITY)] * 2, "what it holds is read at the plan and once more at its delete")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertIn(NOT_DELETED.format(name=SECURITY) + HELD_NOW.format(count=1), said)
        self.assertEqual(said.count(NOT_DELETED.format(name=SECURITY)), 1, "said once")
        self.assert_left_with(p, said, WHY_HELD.format(count=1))

    def test_b1020_nothing_of_a_stage_stack_that_holds_a_bucket_by_its_delete_is_emptied(self) -> None:
        p, said = self.by_its_delete(resources=LEFT_RESOURCE)
        bucket = LEFT_RESOURCE[0]["id"]
        self.assertIn(bucket, [r["id"] for r in (self.world()["stacks"].get(SECURITY) or {}).get("resources", [])], "TRIGGER PRESENT: the stack holds a bucket now")
        self.assertEqual([c for c in self.normalized_calls()[self.mark:] if any(bucket in word for word in c)], [], "no call names the bucket it holds")
        self.assertNotIn(f"Emptying bucket {bucket}", said)
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assert_left_with(p, said, WHY_HELD.format(count=1))

    def test_b1020_a_stage_stack_whose_resources_cannot_be_read_by_its_delete_is_not_deleted(self) -> None:
        # the first read of what the stack holds, before the plan, answers 0; every later one is refused
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {SECURITY} --query length(StackResourceSummaries)", "exit": 254, "stderr": DENIED,
                                   "after": 1}])
        p, said = self.by_its_delete()
        self.assertEqual(self.count_reads(), [read_call(SECURITY)] * 2, "TRIGGER PRESENT: the read before the delete was made, and it was refused")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertIn(NOT_DELETED.format(name=SECURITY) + UNREAD_NOW.format(why=DENIED), said)
        self.assert_left_with(p, said, WHY_UNREAD)

    def test_b1020_beside_a_deployed_stage_the_other_stacks_go_and_the_stack_that_holds_a_resource_stays(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        p, said = self.by_its_delete(resources=LEFT_QUEUE)
        deleted = [c[c.index("--stack-name") + 1] for c in self.later("cloudformation", "delete-stack")]
        self.assertEqual(deleted, ["hamh-direct-control", "hamh-direct-data", NETWORK], "the stacks of the stage that hold what the plan saw are deleted")
        self.assertEqual({c[c.index("--stack-name") + 1] for c in self.count_reads()}, {SECURITY}, "only the stack that was left is read for what it holds")
        self.assertEqual(said.count(NOT_DELETED.format(name=SECURITY)), 1, "said once, in whatever round of the delete pass the stack is met again")
        self.assert_left_with(p, said, WHY_HELD.format(count=1))

    def at_the_read_before_its_delete(self, name: str = SECURITY, **event):
        """The stack changes at the read right before its delete call: the first read of what it holds after the look at the deploy lock."""
        self.set_scenario(on_call=[{"match": " ".join(read_call(name)[1:6]), "armed_by": "deploy-lock", **event}])
        self.seed(name)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(TEARDOWN_PLAN_BARE.format(name=name), said, "TRIGGER PRESENT: the confirmed plan named the stack: it held nothing then")
        self.assertEqual(self.count_reads(), [read_call(name)] * 2, "TRIGGER PRESENT: the read at the plan, and the one read right before the delete")
        self.assertEqual([c for c in self.later("cloudformation", "delete-stack") if name in c], [], "no delete call names the stack")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        return p, said

    def test_b1020_a_stage_stack_that_is_gone_at_the_read_right_before_its_delete_is_not_left(self) -> None:
        p, said = self.at_the_read_before_its_delete(stack_gone=SECURITY)
        self.assertIsNone(self.state_of(SECURITY), "TRIGGER PRESENT: the stack is gone, and teardown made no delete call for it")
        self.assertIn(NOT_DELETED.format(name=SECURITY) + GONE_NOW, said, "the warning says that the stack no longer exists")
        self.assertNotIn(COULD_NOT_BE_READ, said, "nothing says that a stack that is gone could not be read")
        self.assertNotIn("STACKS LEFT", said, "a stack that is gone is not left")
        self.assertNotIn(f"kept: stack {SECURITY}", said)
        self.assertNotIn(f"ok stack {SECURITY} deleted", said, "teardown did not delete it and does not say so")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_beside_a_deployed_stage_a_stack_that_is_gone_at_that_read_is_done_with_and_the_other_stacks_go(self) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True,
                          on_call=[{"match": " ".join(read_call(SECURITY)[1:6]), "armed_by": "deploy-lock", "stack_gone": SECURITY}])
        self.seed(SECURITY)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(TEARDOWN_PLAN_BARE.format(name=SECURITY), said, "TRIGGER PRESENT: the confirmed plan named the stack: it held nothing then")
        self.assertIsNone(self.state_of(SECURITY), "TRIGGER PRESENT: the stack is gone")
        self.assertEqual(self.count_reads(), [read_call(SECURITY)] * 2, "the read at the plan and the one read right before the delete: it is not met again")
        deleted = [c[c.index("--stack-name") + 1] for c in self.later("cloudformation", "delete-stack")]
        self.assertEqual(deleted, ["hamh-direct-control", "hamh-direct-data", NETWORK], "the stacks of the stage are deleted, each once")
        self.assertEqual(said.count(NOT_DELETED.format(name=SECURITY) + GONE_NOW), 1, "said once")
        self.assertNotIn("STACKS LEFT", said)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct ")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_stack_that_appears_under_the_name_after_the_stack_of_the_plan_was_gone_is_kept_as_another_s(self) -> None:
        # the stack of the plan is gone at the read right before its delete, so nothing is noted about it; a stack without the stage's tags that
        # stands under the name when teardown reads the account for its result is another's. A left runner stack under the previous names gives
        # the run a delete call after the pass of the first names: it arms the event that makes the new stack appear at the last list of stacks
        self.set_scenario(on_call=[{"match": " ".join(read_call(SECURITY)[1:6]), "armed_by": "deploy-lock", "stack_gone": SECURITY},
                                   {"match": "cloudformation list-stacks", "armed_by": f"delete-stack --stack-name {OLD_RUNNER}", "stack_left": SECURITY,
                                    "status": "CREATE_IN_PROGRESS"}])
        self.seed(OLD_RUNNER)
        self.seed(SECURITY)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(NOT_DELETED.format(name=SECURITY) + GONE_NOW, said, "TRIGGER PRESENT: the stack of the plan was gone at the read right before its delete")
        self.assertEqual(self.state_of(SECURITY), "CREATE_IN_PROGRESS", "TRIGGER PRESENT: a stack stands under the name at the last read")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [["cloudformation", "delete-stack", "--stack-name", OLD_RUNNER]],
                         "the one delete call is the one under the previous names")
        self.assertIn(KEPT.format(name=SECURITY), said, "the new stack is kept as another's")
        self.assertNotIn("STACKS LEFT", said, "it is not listed as a stack of the stage that was left")
        self.assertNotIn("though the plan named it for deletion", said, "and no warning says that a stack of the plan was not deleted: that stack is gone")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_stage_stack_that_holds_a_resource_and_left_its_state_by_its_delete_is_listed_as_left(self) -> None:
        # what the service does when the change set that was left is executed: the stack leaves the state and gets resources. Here it shows no
        # tag in its new state, so its tags do not say that it is the stage's; the plan named it, and the read at its delete is why it stands
        p, said = self.at_the_read_before_its_delete(stack_left=SECURITY, status="CREATE_IN_PROGRESS", resources=LEFT_QUEUE)
        self.assertEqual(self.state_of(SECURITY), "CREATE_IN_PROGRESS", "TRIGGER PRESENT: the stack left the state the plan saw, and it still stands")
        self.assertEqual(self.world()["stacks"][SECURITY]["tags"], {}, "TRIGGER PRESENT: it shows no tag")
        self.assertIn(NOT_DELETED.format(name=SECURITY) + HELD_NOW.format(count=1), said)
        self.assertIn("STACKS LEFT: 1 stack(s) of stage direct could not be deleted:", said)
        self.assertIn(f"stack {SECURITY} (CREATE_IN_PROGRESS): {WHY_HELD.format(count=1)}", said, "the result lists the stack as left, with what was found")
        self.assertNotIn("though the plan named it for deletion", said, "the one warning of the stack is that of the read: no later read of the delete pass adds one")
        self.assertNotIn(f"kept: stack {SECURITY}", said, "a stack of the plan that teardown did not delete is not named as kept")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct: see the lines above$")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_stack_with_the_stage_s_tags_in_this_state_is_read_before_its_delete_too(self) -> None:
        # not a shape of the service (a stack in this state shows no tag); the stand-in can play it, and the read does not ask for the tags
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "armed_by": "deploy-lock", "stack_left": SECURITY,
                                    "tags": dict(setup_fake_aws.PROJECT_TAGS), "resources": LEFT_QUEUE}])
        self.seed(SECURITY, tags=True)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(TEARDOWN_PLAN.format(name=SECURITY), said, "TRIGGER PRESENT: the confirmed plan named the stack: it held nothing then")
        self.assertIn(NOT_DELETED.format(name=SECURITY) + HELD_NOW.format(count=1), said)
        self.assert_left_with(p, said, WHY_HELD.format(count=1))

    def test_b1020_a_stage_stack_that_its_read_holds_after_another_was_found_gone_keeps_its_reason(self) -> None:
        # two stacks of the stage were left. The delete pass meets the security stack first: it is gone at the read right before its delete.
        # Then it meets the network stack, which holds a resource at its read. What the first read noted, a stack that is gone, must not
        # stand at the second: the stack that holds a resource is held, and the result gives its reason
        self.set_scenario(on_call=[{"match": " ".join(read_call(SECURITY)[1:6]), "armed_by": "deploy-lock", "stack_gone": SECURITY},
                                   {"match": " ".join(read_call(NETWORK)[1:6]), "armed_by": "deploy-lock", "stack_left": NETWORK, "resources": LEFT_QUEUE}])
        self.seed(NETWORK)
        self.seed(SECURITY)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        for name in (NETWORK, SECURITY):
            self.assertIn(TEARDOWN_PLAN_BARE.format(name=name), said, "TRIGGER PRESENT: the confirmed plan named both stacks: they held nothing then")
        gone, held = NOT_DELETED.format(name=SECURITY) + GONE_NOW, NOT_DELETED.format(name=NETWORK) + HELD_NOW.format(count=1)
        self.assertIsNone(self.state_of(SECURITY), "TRIGGER PRESENT: the security stack is gone")
        self.assertIn(gone, said, "TRIGGER PRESENT: it was gone at the read right before its delete")
        self.assertIn(held, said, "TRIGGER PRESENT: the read right before its delete held the network stack")
        self.assertLess(said.index(gone), said.index(held), "TRIGGER PRESENT: the read that found a stack gone stands before the read that held a stack")
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertEqual(sorted(self.count_reads()), sorted([read_call(NETWORK)] * 2 + [read_call(SECURITY)] * 2),
                         "each stack is read at the plan and once right before its delete, and not again")
        self.assert_left_with(p, said, WHY_HELD.format(count=1), NETWORK)


class LeftNothingStoppedCase(StageBase):
    """Before teardown deletes the stacks of the stage it stops what runs in them: it disables the EventBridge rules they list, stops
    their executions and sessions and deletes the versioned endpoints of their runtimes. Nothing of a stack that was left and that teardown then
    leaves is touched by that step. When the delete pass's read finds that such a stack lists something, what the stack holds is read before
    that step, and a stack that holds a resource is left as it is: no rule of it is disabled and no call names what it lists. The rules of a
    deployed stage are disabled as before."""

    by_its_delete = LeftCountAtTheDeleteCase.by_its_delete
    assert_left_with = LeftCountAtTheDeleteCase.assert_left_with

    def rules_disabled(self) -> list:
        return [c[c.index("--name") + 1] for c in self.later("events", "disable-rule")]

    def calls_that_name(self, word: str) -> list:
        return [c for c in self.normalized_calls()[self.mark:] if any(word in part for part in c)]

    def test_b1020_a_rule_of_a_stage_stack_that_holds_one_by_its_delete_is_not_disabled(self) -> None:
        p, said = self.by_its_delete(resources=LEFT_RULE)
        rule = LEFT_RULE[0]["id"]
        self.assertEqual((self.world()["stacks"].get(SECURITY) or {}).get("resources"), LEFT_RULE, "TRIGGER PRESENT: the stack lists a rule now")
        self.assertEqual(self.rules_disabled(), [], "no rule is disabled")
        self.assertEqual(self.world().get("disabled_rules", []), [], "the rule is as it was")
        self.assertEqual(self.calls_that_name(rule), [], "no call names the rule")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertIn("0 stage EventBridge rules have been disabled.", said)
        self.assertEqual(self.count_reads(), [read_call(SECURITY)] * 2, "what it holds is read at the plan and once more in the delete pass")
        self.assertLess(said.index(NOT_DELETED.format(name=SECURITY)), said.index(STOPPING), "that read is made before the step that stops what runs")
        self.assert_left_with(p, said, WHY_HELD.format(count=1))

    def test_b1020_no_call_names_a_state_machine_of_a_stage_stack_that_holds_one_by_its_delete(self) -> None:
        p, said = self.by_its_delete(resources=LEFT_MACHINE)
        machine = LEFT_MACHINE[0]["id"]
        self.assertEqual((self.world()["stacks"].get(SECURITY) or {}).get("resources"), LEFT_MACHINE, "TRIGGER PRESENT: the stack lists a state machine now")
        self.assertEqual(self.calls_that_name(machine), [], "its executions are not listed and not stopped")
        self.assertEqual(self.later("stepfunctions"), [], "no call to Step Functions is made")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assert_left_with(p, said, WHY_HELD.format(count=1))

    def test_b1020_a_stage_stack_that_lists_a_rule_and_whose_resources_cannot_be_counted_by_its_delete_is_left_with_its_rule(self) -> None:
        # the first read of what the stack holds, before the plan, answers 0; every later one is refused
        self.set_scenario(faults=[{"match": " ".join(read_call(SECURITY)[1:6]), "exit": 254, "stderr": DENIED, "after": 1}])
        p, said = self.by_its_delete(resources=LEFT_RULE)
        self.assertEqual(self.count_reads(), [read_call(SECURITY)] * 2, "TRIGGER PRESENT: the read of the delete pass was made, and it was refused")
        self.assertEqual(self.rules_disabled(), [], "no rule is disabled")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertIn(NOT_DELETED.format(name=SECURITY) + UNREAD_NOW.format(why=DENIED), said)
        self.assert_left_with(p, said, WHY_UNREAD)

    def test_b1020_beside_a_deployed_stage_its_own_rule_is_disabled_and_the_rule_of_the_stack_that_is_left_is_not(self) -> None:
        # the stage of nine stacks, whose orchestration stack lists a rule; its observability stack stands as a deploy that was interrupted
        # left it, and by the delete pass it lists a rule
        self.set_scenario(stage_deployed=True, nine_stacks=True, bootstrap_present=True)
        p, said = self.by_its_delete(OBSERVABILITY, resources=LEFT_RULE)
        self.assertEqual((self.world()["stacks"].get(OBSERVABILITY) or {}).get("resources"), LEFT_RULE, "TRIGGER PRESENT: the stack lists a rule now")
        self.assertEqual(self.rules_disabled(), [STAGE_RULE], "the rule of the deployed stage is disabled, as before, and no other rule")
        self.assertEqual(self.calls_that_name(LEFT_RULE[0]["id"]), [], "no call names the rule of the stack that is left")
        self.assertEqual([c for c in self.later("cloudformation", "delete-stack") if OBSERVABILITY in c], [], "no delete call names the stack")
        self.assertIn(f"stack {OBSERVABILITY} (REVIEW_IN_PROGRESS): {WHY_HELD.format(count=1)}", said, "the result lists the stack as left, with what was found")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_no_endpoint_of_a_runtime_that_a_stage_stack_lists_by_its_delete_is_listed_or_deleted(self) -> None:
        # the runtime stands in the account before the run and no stack lists it; by the delete pass the stack that was left lists it
        w = self.open_world()
        w.w.setdefault("runtimes", {})[LEFT_RUNTIME_ID] = {"name": LEFT_RUNTIME_ID.rsplit("-", 1)[0], "arn": LEFT_RUNTIME_ARN, "endpoints": ["DEFAULT", "v1"],
                                                            "tags": {}}
        w.save()
        p, said = self.by_its_delete(resources=[{"logical": "LeftRuntime", "type": "AWS::BedrockAgentCore::Runtime", "id": LEFT_RUNTIME_ARN}])
        self.assertEqual(len((self.world()["stacks"].get(SECURITY) or {}).get("resources") or []), 1, "TRIGGER PRESENT: the stack lists the runtime now")
        self.assertEqual(self.world()["runtimes"][LEFT_RUNTIME_ID]["endpoints"], ["DEFAULT", "v1"], "the endpoints of the runtime are as they were")
        named = [c for c in self.later("bedrock-agentcore-control") if "--agent-runtime-id" in c and LEFT_RUNTIME_ID in c]
        self.assertEqual(named, [], "the endpoints of the runtime are not listed, and none is deleted")
        self.assertEqual([c for c in self.later("bedrock-agentcore-control", "delete-agent-runtime-endpoint") if "--agent-runtime-id" in c], [],
                         "no endpoint of any runtime is deleted")
        self.assert_left_with(p, said, WHY_HELD.format(count=1))

    def test_b1020_a_stack_that_lists_a_rule_and_is_gone_at_the_read_before_the_stop_is_not_held(self) -> None:
        # by the delete pass the stack lists a rule, at the read that stands before the stop it is gone, and at the last list of stacks a stack
        # without the stage's tags stands under the name: nothing was noted about the stack of the plan, so the new one is another's
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "armed_by": "deploy-lock", "stack_left": SECURITY, "resources": LEFT_RULE},
                                   {"match": " ".join(read_call(SECURITY)[1:6]), "armed_by": "deploy-lock", "stack_gone": SECURITY},
                                   {"match": "cloudformation list-stacks", "armed_by": f"delete-stack --stack-name {OLD_RUNNER}", "stack_left": SECURITY,
                                    "status": "CREATE_IN_PROGRESS"}])
        self.seed(OLD_RUNNER)
        self.seed(SECURITY)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(NOT_DELETED.format(name=SECURITY) + GONE_NOW, said, "TRIGGER PRESENT: the stack was gone at the read that stands before the stop")
        self.assertLess(said.index(NOT_DELETED.format(name=SECURITY)), said.index(STOPPING), "TRIGGER PRESENT: that read stood before the stop")
        self.assertEqual(self.state_of(SECURITY), "CREATE_IN_PROGRESS", "TRIGGER PRESENT: a stack stands under the name at the last read")
        self.assertEqual(self.rules_disabled(), [], "no rule is disabled")
        self.assertIn(KEPT.format(name=SECURITY), said, "the new stack is kept as another's")
        self.assertNotIn("STACKS LEFT", said, "it is not listed as a stack of the stage that was left")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_the_warning_of_a_stack_that_is_gone_at_the_read_before_the_stop_is_said_once(self) -> None:
        # by the delete pass the stack lists a rule, and at the read that stands before the stop it is gone. The delete pass still holds its
        # name, so the read right before its delete call is made as well and finds it gone once more: one warning says so, and not two
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "armed_by": "deploy-lock", "stack_left": SECURITY, "resources": LEFT_RULE},
                                   {"match": " ".join(read_call(SECURITY)[1:6]), "armed_by": "deploy-lock", "stack_gone": SECURITY}])
        self.seed(SECURITY)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(TEARDOWN_PLAN_BARE.format(name=SECURITY), said, "TRIGGER PRESENT: the confirmed plan named the stack: it held nothing then")
        self.assertIsNone(self.state_of(SECURITY), "TRIGGER PRESENT: the stack is gone")
        self.assertEqual(self.count_reads(), [read_call(SECURITY)] * 3,
                         "TRIGGER PRESENT: after the read at the plan the stack was read before the stop and once more right before its delete")
        self.assertEqual(said.count(NOT_DELETED.format(name=SECURITY) + GONE_NOW), 1, "the warning that the stack no longer exists is said once")
        self.assertEqual(said.count(NOT_DELETED.format(name=SECURITY)), 1, "and no other warning says that the stack is not deleted")
        self.assertEqual(self.rules_disabled(), [], "no rule is disabled")
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertNotIn("STACKS LEFT", said, "a stack that is gone is not left")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_rule_that_a_stage_stack_no_longer_lists_at_the_read_before_the_stop_is_not_disabled_and_the_stack_is_deleted(self) -> None:
        # by the delete pass's read the stack lists a rule; at the read that stands before the stop it holds nothing again, as the plan saw
        # it. The row that the delete pass read is not the stack's any more: no rule is disabled, and the stack is deleted as a stack that
        # holds nothing, after one more read right before its delete call
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "armed_by": "deploy-lock", "stack_left": SECURITY, "resources": LEFT_RULE},
                                   {"match": " ".join(read_call(SECURITY)[1:6]), "armed_by": "deploy-lock", "stack_left": SECURITY}])
        self.seed(SECURITY)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(TEARDOWN_PLAN_BARE.format(name=SECURITY), said, "TRIGGER PRESENT: the confirmed plan named the stack: it held nothing then")
        self.assertEqual(self.count_reads(), [read_call(SECURITY)] * 3,
                         "TRIGGER PRESENT: the delete pass's read found a row of the stack, so what it holds was read before the stop: the read at the "
                         "plan, that read, and the read right before the delete call")
        calls = self.normalized_calls()[self.mark:]
        self.assertEqual(calls[calls.index(["cloudformation", "delete-stack", "--stack-name", SECURITY]) - 1], read_call(SECURITY),
                         "the third read is the call right before the delete call")
        self.assertEqual(self.rules_disabled(), [], "no rule is disabled")
        self.assertEqual(self.calls_that_name(LEFT_RULE[0]["id"]), [], "no call names the rule that the stack listed for a moment")
        self.assertIn("0 stage EventBridge rules have been disabled.", said)
        self.assertEqual(self.later("cloudformation", "delete-stack"), [["cloudformation", "delete-stack", "--stack-name", SECURITY]],
                         "one delete call, for the stack that holds nothing")
        self.assertIsNone(self.state_of(SECURITY), "the stack is gone")
        self.assertNotIn(NOT_DELETED.format(name=SECURITY), said, "nothing says that the stack was not deleted")
        self.assertNotIn("STACKS LEFT", said)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_the_stand_in_counts_a_disabled_rule_as_a_call_that_changes_the_account(self) -> None:
        self.assertTrue(is_mutating(["events", "disable-rule", "--name", "a-rule"]))
        self.assertTrue(is_mutating(["--profile", "work", "--region", "us-east-1", "events", "disable-rule", "--name", "a-rule", "--event-bus-name", "a-bus"]))
        self.assertFalse(is_mutating(["events", "list-rules", "--name-prefix", "hamh-direct-"]), "a read of the rules is no change")


class ChangedStageStackCase(StageBase):
    """The stage's twin of the warning for the runner stack: the confirmed plan names a stack of the stage for deletion, and the delete
    pass finds a stack of that name that is not the stage's any more (another state without the stage's tags, a tag of another, tags that cannot
    be read). Teardown does not delete it, and one warning says so before the result prints its kept: line. The exit code is the one a kept
    stack had. The stand-in's event fires at the first list of stacks after the look at the deploy lock, which is the delete pass's."""

    def changed(self, name: str = SECURITY, seed_status: str = "REVIEW_IN_PROGRESS", **event):
        if event:
            self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "armed_by": "deploy-lock", **event}])
        self.seed(name, seed_status)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        plan = TEARDOWN_PLAN_BARE.format(name=name) if seed_status == "REVIEW_IN_PROGRESS" else f"stack {name} ({seed_status})"
        self.assertIn(plan, said, "TRIGGER PRESENT: the confirmed plan named the stack")
        self.assertEqual([c for c in self.later("cloudformation", "delete-stack") if name in c], [], "no delete call names the stack that changed")
        self.assertNotIn(f"ok stack {name} deleted", said)
        return p, said

    def assert_warned_and_kept(self, p, said: str, warning: str, kept: str, code: int = 0) -> None:
        self.assertEqual(said.count(warning), 1, "one warning says that a stack that the plan named for deletion was not deleted")
        self.assertEqual(said.count(NOT_AS_PLANNED), 1, "and no second one")
        self.assertIn(kept, said, "the stack is kept and named")
        self.assertLess(said.index(warning), said.index(kept), "the warning stands before the result and its kept: line")
        self.assertNotIn("STACKS LEFT", said, "it is not listed as a stack of the stage that could not be deleted")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assertEqual(p.returncode, code, self.out(p))

    def test_b1020_a_left_stage_stack_that_is_in_another_state_by_the_delete_pass_is_warned_of_and_kept(self) -> None:
        p, said = self.changed(stack_left=SECURITY, status="CREATE_IN_PROGRESS")
        self.assertEqual(self.state_of(SECURITY), "CREATE_IN_PROGRESS", "TRIGGER PRESENT: the stack changed while teardown ran")
        self.assert_warned_and_kept(p, said, CHANGED_LEFT.format(name=SECURITY, state="CREATE_IN_PROGRESS"), KEPT.format(name=SECURITY))

    def test_b1020_a_left_stage_stack_that_shows_a_tag_by_the_delete_pass_is_warned_of_and_kept(self) -> None:
        p, said = self.changed(stack_left=SECURITY, tags={"owner": "somebody-else"})
        self.assertEqual(self.world()["stacks"][SECURITY]["tags"], {"owner": "somebody-else"}, "TRIGGER PRESENT: the stack shows a tag now")
        self.assert_warned_and_kept(p, said, CHANGED_LEFT_TAG.format(name=SECURITY), KEPT.format(name=SECURITY))
        self.assertNotIn("(it is REVIEW_IN_PROGRESS now)", said, "the stack is in the state the plan saw: the words say what changed, the tag")

    def test_b1020_a_stage_stack_that_lost_the_stage_s_tags_by_the_delete_pass_is_warned_of_and_kept(self) -> None:
        # the plan saw the stack with the stage's two tags; by the delete pass a stack of that name shows another's tag
        p, said = self.changed(NETWORK, "CREATE_COMPLETE", stack_left=NETWORK, status="CREATE_COMPLETE", tags={"owner": "somebody-else"})
        self.assertEqual(self.world()["stacks"][NETWORK]["tags"], {"owner": "somebody-else"}, "TRIGGER PRESENT: the stack shows another's tag now")
        self.assert_warned_and_kept(p, said, CHANGED_TAGS.format(name=NETWORK, state="CREATE_COMPLETE"), KEPT.format(name=NETWORK))

    def test_b1020_a_stage_stack_whose_tags_cannot_be_read_by_the_delete_pass_is_warned_of_and_kept(self) -> None:
        # the tags are read for the plan, and every later read of them is refused: the delete pass cannot tell whose the stack is, so it leaves it
        self.set_scenario(faults=[{"match": " ".join(tag_read(SECURITY)[1:6]), "exit": 254, "stderr": TAGS_DENIED, "after": 1}])
        p, said = self.changed()
        self.assertEqual(self.state_of(SECURITY), "REVIEW_IN_PROGRESS", "the stack is as it was")
        self.assert_warned_and_kept(p, said, CHANGED_UNREAD.format(name=SECURITY), KEPT_UNREAD.format(name=SECURITY), code=8)

    def test_b1020_a_stage_stack_that_is_gone_by_the_delete_pass_gets_no_warning(self) -> None:
        p, said = self.changed(stack_gone=SECURITY)
        self.assertIsNone(self.state_of(SECURITY), "TRIGGER PRESENT: the stack is gone, and teardown made no delete call for it")
        self.assertNotIn(NOT_AS_PLANNED, said, "a stack that is gone was not left by the delete pass: there is nothing to warn of")
        self.assertNotIn(f"kept: stack {SECURITY}", said)
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_stack_that_was_another_s_at_the_plan_gets_its_kept_line_and_no_warning(self) -> None:
        # the plan never named it: a stack with the name of a stage stack and another's tag, beside a stack of the stage that was left
        self.seed(NETWORK, "CREATE_COMPLETE", tags={"owner": "somebody-else"})
        self.seed(SECURITY)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIsNone(self.state_of(SECURITY), "TRIGGER PRESENT: the stack that was left is deleted, so there was a delete pass")
        self.assertIn(KEPT.format(name=NETWORK), said)
        self.assertNotIn(NOT_AS_PLANNED, said, "the plan did not name the kept stack for deletion")
        self.assertEqual(p.returncode, 0, self.out(p))


class LeftUnfinishedDeleteCase(StageBase):
    """The stage's twin of the unfinished delete of the runner stack: the delete call for a stack of the stage that was left is taken,
    and the stack is still being deleted when the AWS CLI stops waiting (the stand-in's scenario `delete_unfinished`). A stack in
    DELETE_IN_PROGRESS shows no tag, as it showed none in REVIEW_IN_PROGRESS, so its tags do not say that it is the stage's. Teardown touched it:
    the result lists it as left, says that its delete was started and had not finished, and the exit code is 8."""

    def unfinished(self, name: str = SECURITY):
        self.set_scenario(delete_unfinished=[name])
        self.seed(name)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(["cloudformation", "delete-stack", "--stack-name", name], self.later("cloudformation", "delete-stack"),
                      "TRIGGER PRESENT: the delete call was made and taken")
        self.assertIn(NOT_FINISHED.format(name=name), said, "TRIGGER PRESENT: the wait ended before the stack was gone")
        return p, said

    def test_b1020_a_left_stage_stack_whose_delete_has_not_finished_is_listed_as_left_and_its_delete_as_started(self) -> None:
        p, said = self.unfinished()
        self.assertEqual(self.state_of(SECURITY), "DELETE_IN_PROGRESS", "TRIGGER PRESENT: the stack is still being deleted when teardown ends")
        self.assertEqual(self.world()["stacks"][SECURITY]["tags"], {}, "TRIGGER PRESENT: it shows no tag")
        self.assertIn("STACKS LEFT: 1 stack(s) of stage direct could not be deleted:", said)
        self.assertIn(STARTED_ROW.format(name=SECURITY, state="DELETE_IN_PROGRESS"), said)
        self.assertNotIn("though the plan named it for deletion", said, "a stack whose delete this run started is not warned of as a stack that was not deleted")
        self.assertNotIn(f"kept: stack {SECURITY}", said, "teardown does not name a stack whose delete it started as kept")
        self.assertNotIn(f"stack {SECURITY} was not touched", said, "and does not say that it was not touched")
        self.assertNotIn(f"ok stack {SECURITY} deleted", said)
        self.assertEqual(self.count_reads(), [read_call(SECURITY)] * 2, "what it holds is read at the plan and once before its first delete call, and not again")
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY INCOMPLETE stage=direct: see the lines above$")
        self.assertNotRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks")
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_under_the_previous_names_the_unfinished_delete_is_listed_the_same_way(self) -> None:
        old = setup_fake_aws.leg(SECURITY)
        p, said = self.unfinished(old)
        self.assertEqual(self.state_of(old), "DELETE_IN_PROGRESS", "TRIGGER PRESENT: the stack is still being deleted when teardown ends")
        self.assertIn(STARTED_ROW.format(name=old, state="DELETE_IN_PROGRESS"), said)
        self.assertNotIn(f"kept: stack {old}", said)
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_left_stage_stack_whose_delete_has_failed_by_the_last_read_is_listed_as_failed(self) -> None:
        # the delete had not finished when the wait ended, and by the time teardown reads the account for its result it has failed
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "armed_by": "wait stack-delete-complete", "stack_left": SECURITY,
                                    "status": "DELETE_FAILED"}])
        p, said = self.unfinished()
        self.assertEqual(self.state_of(SECURITY), "DELETE_FAILED", "TRIGGER PRESENT: the stack stands in DELETE_FAILED at the last read")
        self.assertIn(FAILED_ROW.format(name=SECURITY), said)
        self.assertNotIn(STARTED_ROW.format(name=SECURITY, state="DELETE_FAILED"), said, "a delete that failed has ended: nothing says that it had not finished")
        self.assertNotIn(f"kept: stack {SECURITY}", said)
        self.assertEqual(p.returncode, 8, self.out(p))

    def test_b1020_a_left_stage_stack_whose_delete_ends_before_the_last_read_is_not_listed_as_left(self) -> None:
        # the delete had not finished when the wait ended, and it has by the time teardown reads the account for its result
        self.set_scenario(on_call=[{"match": "cloudformation list-stacks", "armed_by": "wait stack-delete-complete", "stack_gone": SECURITY}])
        p, said = self.unfinished()
        self.assertIsNone(self.state_of(SECURITY), "TRIGGER PRESENT: the stack is gone at the last read")
        self.assertNotIn("STACKS LEFT", said, "a stack that is gone is not left")
        self.assertNotIn(f"kept: stack {SECURITY}", said)
        self.assertRegex(p.stdout, r"(?m)^TEARDOWN-INVENTORY 0 stacks stage=direct runner=none$")
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_stack_of_the_name_that_teardown_did_not_start_to_delete_keeps_its_kept_line(self) -> None:
        # the same state without a delete call of this run: the stack is another's or an earlier run's, and the line says what it always said
        self.seed(SECURITY, "DELETE_IN_PROGRESS", tags=False)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assert_no_delete_call()
        self.assertIn(KEPT.format(name=SECURITY), said)
        self.assertNotIn("STACKS LEFT", said)
        self.assertEqual(p.returncode, 0, self.out(p))

    def test_b1020_a_deployed_stack_of_the_stage_whose_delete_failed_keeps_the_row_with_its_state_alone(self) -> None:
        # the words "its delete was started and failed" belong to a stack that was left and whose delete this run started. A stack of the stage
        # that was deployed, with the stage's tags, and whose delete fails (the stand-in's scenario `delete_fails`) keeps the row it always
        # had: its name and its state, with the state as what is said of it
        self.set_scenario(delete_fails=[SECURITY])
        self.seed(SECURITY, "CREATE_COMPLETE", resources=LEFT_QUEUE)
        p = self.run_full(*self.TEAR)
        said = self.flat_all(p)
        self.assertIn(f"stack {SECURITY} (CREATE_COMPLETE)", said, "TRIGGER PRESENT: the confirmed plan named the stack as a stack of the stage")
        self.assertEqual(self.world()["stacks"][SECURITY]["tags"], setup_fake_aws.PROJECT_TAGS, "TRIGGER PRESENT: it shows the stage's tags")
        self.assertIn(["cloudformation", "delete-stack", "--stack-name", SECURITY], self.later("cloudformation", "delete-stack"),
                      "TRIGGER PRESENT: the delete call was made and taken")
        self.assertEqual(self.state_of(SECURITY), "DELETE_FAILED", "TRIGGER PRESENT: the stack stands in DELETE_FAILED at the last read")
        self.assertEqual(self.count_reads(), [], "TRIGGER PRESENT: it is no stack that was left: what it holds was never counted")
        self.assertIn(f"the stack {SECURITY} could not be deleted (DELETE_FAILED)", said)
        self.assertIn("STACKS LEFT: 1 stack(s) of stage direct could not be deleted:", said)
        self.assertRegex(p.stdout, rf"(?m)^\s*stack {SECURITY} \(DELETE_FAILED\): DELETE_FAILED$", "the row holds the state and nothing else")
        self.assertNotIn("its delete was started and failed", said, "the words of a stack that was left are not said of a stack of the deployed stage")
        self.assertEqual(p.returncode, 8, self.out(p))


class LeftEmptyRunCase(StageBase):
    """The stack holds no resource: a full setup and an update go on as for a stage whose stack is not made yet, and the wait after an interrupted
    build does not look for it."""

    def test_b1010_the_wait_after_an_interrupted_build_does_not_look_for_the_stack(self) -> None:
        self.interrupted_first_deploy()
        self.seed()
        p = self.run_full(*self.ARGS, HAMH_SETUP_STACK_LOOKS="3")
        said = self.flat_all(p)
        self.assertIn("while it was changing the stage", said, "TRIGGER PRESENT: this run met the lock of a build that ended mid-deploy")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_not_called_a_change(said)
        self.assertIn(PLAN_NOTE.format(name=NETWORK), said)
        self.assert_read_once()
        self.assertEqual(self.later("cloudformation", "delete-stack", "--stack-name", NETWORK), [], "setup deletes no stack in this state")
        self.assertEqual(self.state_of(), "CREATE_COMPLETE", "the deploy of this run made the stack")
        self.assertIsNone(self.lock())

    def test_b1010_the_wait_makes_one_list_of_the_stage_and_no_row_of_looks(self) -> None:
        self.interrupted_first_deploy()
        self.seed()
        p = self.run_full(*self.ARGS, HAMH_SETUP_STACK_LOOKS="3")
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.normalized_calls()[self.mark:]
        build = next(n for n, c in enumerate(calls) if c[:2] == ["codebuild", "start-build"])
        lists = [c for c in calls[:build] if c[:2] == ["cloudformation", "list-stacks"] and any("hamh-direct-" in word for word in c)]
        self.assertEqual(len(lists), 1, "the stage is listed once before the build, not once a look:\n" + "\n".join(" ".join(c) for c in lists))
        self.assertEqual([c for c in calls[:build] if c[:2] == ["cloudformation", "delete-stack"]], [], "the wait makes no delete-stack call")

    def test_b1010_the_wait_still_waits_for_a_stack_that_is_being_changed_beside_it(self) -> None:
        self.interrupted_first_deploy()
        self.seed()
        self.seed("hamh-direct-data", status="CREATE_IN_PROGRESS", polls_left=4, then="CREATE_COMPLETE")
        self.set_scenario(list_settles=True)
        p = self.run_full(*self.ARGS, HAMH_SETUP_STACK_LOOKS="9")
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"{WAITING} hamh-direct-data (CREATE_IN_PROGRESS) to settle before this run deploys again", said)
        self.assertNotIn(f"{WAITING} {NETWORK}", said, "the stack that was left is not waited for")
        self.assertEqual(said.count(PLAN_NOTE.format(name=NETWORK)), 1, "the stack is named once, however many looks the wait made")
        counts = [c for c in self.later("cloudformation", "list-stack-resources") if "length(StackResourceSummaries)" in c]
        self.assertGreaterEqual(len(counts), 2, "the stack that was left is read with each list of the stage")
        self.assertEqual([c for c in counts if c != read_call(NETWORK)], [], "and no other stack is read")

    def test_b1010_a_full_setup_goes_on_and_its_deploy_makes_the_stack(self) -> None:
        self.seed()
        p = self.run_full(*self.ARGS)
        said = self.flat_all(p)
        self.assertIn("REVIEW_IN_PROGRESS", said, "TRIGGER PRESENT: the run met the stack that was left")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_not_called_a_change(said)
        self.assertEqual(said.count(PLAN_NOTE.format(name=NETWORK)), 1, self.out(p))
        self.assert_read_once()
        self.assertEqual(self.later("cloudformation", "delete-stack", "--stack-name", NETWORK), [], "setup deletes no stack in this state")
        self.assertEqual(self.state_of(), "CREATE_COMPLETE", "the deploy made the stack")

    def test_b1010_a_full_setup_on_a_deployed_stage_reads_it_as_deployed(self) -> None:
        self.deployed()
        self.seed(REPORTS)
        p = self.run_full(*self.ARGS)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("already deployed", said)
        self.assert_not_called_a_change(said)
        self.assert_no_delete_call()
        self.assertEqual(self.later("codebuild", "start-build"), [], "nothing is built on a deployed stage")

    def test_b1010_an_update_goes_on_and_names_the_stack_in_its_plan(self) -> None:
        self.deployed()
        self.commit_more()
        self.seed(REPORTS)
        p = self.run_full(*self.UPDATE)
        said = self.flat_all(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_not_called_a_change(said)
        # issue 1048: a deploy makes the nine stacks of the stage and no other, so the note of a stack of another name promises no deploy
        self.assertIn(PLAN_NOTE_OTHER.format(name=REPORTS), said)
        self.assertNotIn(PLAN_NOTE.format(name=REPORTS), said)
        self.assertEqual(self.later("cloudformation", "delete-stack", "--stack-name", REPORTS), [])


class RunningBuildCase(StageBase):
    """While the deploy lock records a build of this stage that is running, a new stack passes through this state between the two steps of its
    deploy. Status and doctor then say that the running deploy makes the stack, and do not say that nothing is changing it; their other lines and
    their exit code are those without the stack. Without a running build the sentence is the one of a stack that was left."""

    UNTRUE_NOW = ("nothing is changing it", "a deploy that was interrupted", "the next deploy of the stage makes it")

    def running_first_build(self) -> str:
        """A first full setup lost its connection while it followed its build: the build runs on and the deploy lock records it."""
        self.set_scenario(connection_lost=True)
        first = self.run_full(*self.ARGS)
        self.assertEqual(first.returncode, 6, self.out(first))
        self.set_scenario(connection_lost=False, build={"hang": True})
        build = self.lock_fields().get("build")
        self.assertTrue(build, "TRIGGER PRESENT: the deploy lock records the build")
        return build

    def names_the_running_deploy(self, command: tuple, label: str) -> None:
        build = self.running_first_build()
        before = self.run_full(*command)
        self.seed()
        p = self.run_full(*command)
        self.assertEqual(self.labelled(p, label), [LEFT_RUNNING.format(name=NETWORK, build=build)], self.out(p))
        for untrue in self.UNTRUE_NOW:
            self.assertNotIn(untrue, p.stdout + p.stderr, "a build of this stage is running")
        self.assertEqual(self.lines_but(p, label), before.stdout.splitlines(), "every other line is that of the same command without the stack")
        self.assertEqual(p.returncode, before.returncode, "and so is the exit code:\n" + self.out(p))
        self.assert_read_once()
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [], "a read changes nothing in the account")
        self.assertEqual(self.state_of(), "REVIEW_IN_PROGRESS", "the stack is as it was")

    def test_b1010_status_says_that_the_running_deploy_makes_the_stack(self) -> None:
        self.names_the_running_deploy(self.STATUS, "  left:     ")
        p = self.run_full(*self.STATUS)
        self.assertEqual(p.returncode, 6, self.out(p))
        self.assertIn("STATUS stage=direct state=deploying ", p.stdout)
        self.assertRegex(p.stdout, r"(?m)^  build:    \S+ IN_PROGRESS", "TRIGGER PRESENT: status names the running build")

    def test_b1010_doctor_says_that_the_running_deploy_makes_the_stack(self) -> None:
        self.names_the_running_deploy(self.DOCTOR, "WARN left-stack ")

    def test_b1010_doctor_reads_the_deploy_lock_only_when_it_names_a_left_stack(self) -> None:
        self.running_first_build()
        mark = len(self.normalized_calls())
        p = self.run_full(*self.DOCTOR)
        self.assertEqual(self.labelled(p, "WARN left-stack "), [], self.out(p))
        calls = self.normalized_calls()[mark:]
        self.assertEqual([c for c in calls if c[:2] == ["codebuild", "batch-get-builds"]], [], "a doctor without such a stack does not look at a build")
        self.assertEqual([c for c in calls if c[:2] == ["ssm", "get-parameter"] and any("deploy-lock" in word for word in c)], [],
                         "and does not read the deploy lock")

    def test_b1010_with_a_lock_whose_build_has_ended_the_sentence_is_that_of_a_stack_that_was_left(self) -> None:
        self.interrupted_first_deploy()
        self.assertTrue(self.lock_fields().get("build"), "TRIGGER PRESENT: the deploy lock records a build, and it has ended")
        self.seed()
        for command, label in ((self.STATUS, "  left:     "), (self.DOCTOR, "WARN left-stack ")):
            with self.subTest(command=command[0]):
                p = self.run_full(*command)
                self.assertEqual(self.labelled(p, label), [LEFT.format(name=NETWORK)], self.out(p))
                self.assertNotIn("the deploy that is running now", p.stdout + p.stderr)

    def test_b1010_the_plan_of_a_run_that_attaches_to_the_running_build_says_that_the_build_makes_the_stack(self) -> None:
        build = self.running_first_build()
        self.seed()
        p = self.run_full(*self.ARGS, "--dry-run")
        said = self.flat_all(p)
        self.assertIn(f"a build of this commit is already running ({build})", said, "TRIGGER PRESENT: the run attaches to the running build")
        self.assertIn(PLAN_NOTE_RUNNING.format(name=NETWORK), said, self.out(p))
        for untrue in self.UNTRUE_NOW:
            self.assertNotIn(untrue, said, "a build of this stage is running")
        self.assert_no_delete_call()


class NotEmptyCase(StageBase):
    """The stack holds a resource, or what it holds cannot be read: it is never treated as empty. Status and doctor say what they read; teardown,
    the full setup and the update end at once and change nothing."""

    def console(self) -> dict:
        return {"account": self.ACCOUNT, "region": self.REGION}

    def held(self) -> None:
        self.seed(resources=LEFT_RESOURCE)

    def unreadable(self) -> None:
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {NETWORK}", "exit": 254, "stderr": DENIED}])
        self.seed()

    def assert_ended_at_once(self, p, code: int) -> str:
        self.assertEqual(p.returncode, code, self.out(p))
        said = self.flat_all(p)
        self.assert_not_called_a_change(said)
        self.assertNotIn("is REVIEW_IN_PROGRESS and holds no resource", said, "the stack was not read as empty")
        self.assertEqual(self.changes(), [], "nothing was changed in the account")
        self.assert_no_delete_call()
        self.assertEqual(self.later("codebuild", "start-build"), [], "no build was started")
        self.assertEqual(self.state_of(), "REVIEW_IN_PROGRESS", "the stack is as it was")
        self.assertIn(f"in the CloudFormation console (account {self.ACCOUNT}, Region {self.REGION})", said)
        self.assertNotIn("aws cloudformation", said, "no command to type")
        return said

    def test_b1010_status_and_doctor_say_that_the_stack_holds_resources(self) -> None:
        self.held()
        for command, label in ((self.STATUS, "  left:     "), (self.DOCTOR, "WARN left-stack ")):
            with self.subTest(command=command[0]):
                p = self.run_full(*command)
                self.assertEqual(self.labelled(p, label), [HOLDS.format(name=NETWORK, count=1, **self.console())], self.out(p))
                self.assert_not_called_a_change(self.flat_all(p))
        p = self.run_full(*self.STATUS)
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertIn("STATUS stage=direct state=broken ", p.stdout)
        self.assertIn(f"not healthy: {NETWORK} REVIEW_IN_PROGRESS", p.stdout)
        q = self.run_full(*self.DOCTOR)
        self.assertEqual(q.returncode, 3, self.out(q))
        self.assertIn(f"FAIL stage direct has a stack that is not healthy: {NETWORK} REVIEW_IN_PROGRESS", q.stdout)
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [])

    def test_b1010_status_and_doctor_say_what_they_could_not_read(self) -> None:
        self.unreadable()
        for command, label in ((self.STATUS, "  left:     "), (self.DOCTOR, "WARN left-stack ")):
            with self.subTest(command=command[0]):
                p = self.run_full(*command)
                self.assertEqual(self.labelled(p, label), [UNREAD.format(name=NETWORK, why=DENIED, **self.console())], self.out(p))
                self.assertIn(f"{NETWORK} REVIEW_IN_PROGRESS", p.stdout)
                self.assert_not_called_a_change(self.flat_all(p))
        self.assertEqual(self.run_full(*self.STATUS).returncode, 5)
        self.assert_no_delete_call()
        self.assertEqual(self.changes(), [])

    def test_b1010_teardown_ends_at_once_for_a_stack_that_holds_a_resource(self) -> None:
        self.held()
        p = self.run_full(*self.TEAR)
        said = self.assert_ended_at_once(p, 7)
        self.assertIn(f"the stack {NETWORK} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", said)
        self.assertIn("This one is not empty, so teardown does not go on. Nothing is deleted.", said)
        self.assertIn("You run ./setup.sh --teardown again when the stack has settled or is deleted.", said)

    def test_b1010_teardown_ends_at_once_for_a_stack_it_cannot_read(self) -> None:
        self.unreadable()
        p = self.run_full(*self.TEAR)
        said = self.assert_ended_at_once(p, 1)
        self.assertIn(f"could not read what the stack {NETWORK} holds (it is REVIEW_IN_PROGRESS): {DENIED}", said)
        self.assertIn("CloudFormation is not changing it, so teardown did not wait for it. Nothing is deleted.", said)
        self.assertIn("cloudformation:ListStackResources, then run ./setup.sh --teardown again", said)

    def test_b1010_a_full_setup_ends_at_once_for_a_stack_that_holds_a_resource(self) -> None:
        self.held()
        p = self.run_full(*self.ARGS)
        said = self.assert_ended_at_once(p, 7)
        self.assertIn(f"the stack {NETWORK} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", said)
        self.assertIn("This one is not empty, so setup does not build on it. Nothing was changed.", said)
        self.assertIn("Run ./setup.sh --full again when the stack has settled or is deleted.", said)

    def test_b1010_a_full_setup_ends_at_once_for_a_stack_it_cannot_read(self) -> None:
        self.unreadable()
        p = self.run_full(*self.ARGS)
        said = self.assert_ended_at_once(p, 1)
        self.assertIn(f"could not read what the stack {NETWORK} holds (it is REVIEW_IN_PROGRESS): {DENIED}", said)
        self.assertIn("CloudFormation is not changing it, so setup did not wait for it. Nothing was changed.", said)
        self.assertIn("cloudformation:ListStackResources, then run ./setup.sh --full again", said)

    def test_b1010_the_run_after_an_interrupted_build_ends_at_once_and_does_not_look(self) -> None:
        self.interrupted_first_deploy()
        for seed, code in ((self.held, 7), (self.unreadable, 1)):
            with self.subTest(code=code):
                seed()
                p = self.run_full(*self.ARGS, HAMH_SETUP_STACK_LOOKS="3")
                self.assert_ended_at_once(p, code)
                lists = [c for c in self.later("cloudformation", "list-stacks") if any("hamh-direct-" in word for word in c)]
                self.assertEqual(len(lists), 1, "one list of the stage, no row of looks")
                self.assertEqual(self.lock_fields().get("mark"), "deploy-interrupted", "the lock of the ended build is left as it was")

    def test_b1010_an_update_ends_at_once_for_a_stack_that_holds_a_resource(self) -> None:
        self.deployed()
        self.commit_more()
        self.seed(REPORTS, resources=LEFT_RESOURCE)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 7, self.out(p))
        said = self.flat_all(p)
        self.assertIn(f"the stack {REPORTS} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", said)
        self.assertIn("Run ./setup.sh --update again when the stack has settled or is deleted.", said)
        self.assert_not_called_a_change(said)
        self.assertEqual(self.changes(), [])


class UnchangedCase(StageBase):
    """Every other state keeps what it had on every route: a stack that is being changed still reads as deploying, still holds teardown with exit
    7 and is still waited for, and what such a stack holds is not read. A stack with the stage's name in another state that shows no tag is not the
    stage's for teardown."""

    def changing(self, status: str = "UPDATE_ROLLBACK_IN_PROGRESS") -> None:
        self.seed(status=status, polls_left=10 ** 6, then="UPDATE_ROLLBACK_COMPLETE")

    def assert_not_read(self) -> None:
        self.assertEqual(self.later("cloudformation", "list-stack-resources", "--stack-name", NETWORK, "--query", "length(StackResourceSummaries)"), [],
                         "only a stack in REVIEW_IN_PROGRESS has the count of its resources read")

    def test_b1010_status_and_doctor_still_read_a_stack_that_is_being_changed_as_deploying(self) -> None:
        for status in ("CREATE_IN_PROGRESS", "UPDATE_ROLLBACK_IN_PROGRESS", "IMPORT_IN_PROGRESS"):
            with self.subTest(status=status):
                self.changing(status)
                p = self.run_full(*self.STATUS)
                self.assertEqual(p.returncode, 6, self.out(p))
                self.assertIn("STATUS stage=direct state=deploying ", p.stdout)
                self.assertIn(f"  stage:    deploying (1 stacks; being changed: {NETWORK} {status})\n", p.stdout)
                self.assertEqual(self.labelled(p, "  left:     "), [])
                q = self.run_full(*self.DOCTOR)
                self.assertEqual(q.returncode, 3, self.out(q))
                self.assertIn(f"FAIL stage direct is being changed right now: {NETWORK} {status}", q.stdout)
                self.assertEqual(self.labelled(q, "WARN left-stack "), [])
                self.assert_not_read()

    def test_b1010_teardown_still_ends_with_exit_7_for_a_stack_that_is_being_changed(self) -> None:
        for status in ("CREATE_IN_PROGRESS", "UPDATE_ROLLBACK_IN_PROGRESS"):
            with self.subTest(status=status):
                self.changing(status)
                p = self.run_full(*self.TEAR)
                self.assertEqual(p.returncode, 7, self.out(p))
                said = " ".join(p.stderr.split())
                self.assertIn(f"the stack {NETWORK} is {status}: {STACK_CHANGE}", said)
                self.assertIn(WAIT_FOR_THE_CHANGE, said)
                self.assertEqual(self.changes(), [])
                self.assert_not_read()

    def test_b1010_a_full_setup_still_ends_with_exit_7_for_a_stack_that_is_being_changed(self) -> None:
        self.changing()
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 7, self.out(p))
        said = " ".join(p.stderr.split())
        self.assertIn(f"the stage direct in account {self.ACCOUNT} {BEING_CHANGED}: {NETWORK} UPDATE_ROLLBACK_IN_PROGRESS", said)
        self.assertIn(WAIT_FOR_IT, said)
        self.assertEqual(self.changes(), [])
        self.assert_not_read()

    def test_b1010_the_wait_still_looks_its_count_for_a_stack_that_is_being_changed(self) -> None:
        self.interrupted_first_deploy()
        self.changing()
        p = self.run_full(*self.ARGS, HAMH_SETUP_STACK_LOOKS="3")
        self.assertEqual(p.returncode, 6, self.out(p))
        said = self.flat_all(p)
        self.assertIn(f"{WAITING} {NETWORK} (UPDATE_ROLLBACK_IN_PROGRESS) to settle before this run deploys again", said)
        self.assertIn(f"the stack {NETWORK} is still UPDATE_ROLLBACK_IN_PROGRESS {STILL_AFTER}", said)
        lists = [c for c in self.later("cloudformation", "list-stacks") if any("hamh-direct-" in word for word in c)]
        self.assertEqual(len(lists), 4, "the list of the run and one list a look")
        self.assert_not_read()

    def test_b1010_a_stack_with_the_name_and_without_the_tags_is_not_the_stage_s_for_teardown(self) -> None:
        # only the state REVIEW_IN_PROGRESS makes a stack of the name without a tag the stage's own: in every other state it is kept, as before
        for status in ("CREATE_COMPLETE", "ROLLBACK_COMPLETE", "CREATE_IN_PROGRESS", "UPDATE_ROLLBACK_IN_PROGRESS", "DELETE_FAILED"):
            with self.subTest(status=status):
                self.seed(status=status, tags=False)
                p = self.run_full(*self.TEAR)
                said = self.flat_all(p)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertIn(KEPT.format(name=NETWORK), said)
                self.assertIn("Nothing to tear down", said)
                self.assert_no_delete_call()
                self.assertEqual(self.changes(), [])
                self.assertEqual(self.state_of(), status, "teardown never touches a stack that does not carry the stage's tags")
                self.assert_not_read()


class StageReadCase(HelperCase):
    """`pf_stage` at the level of the helper: which stacks it reads, what each answer of the read makes of the stage, and what it leaves in the
    list of the stage's stacks."""

    TAB = "\t"

    def listing(self, *rows: tuple) -> str:
        return "\n".join(f"{name}{self.TAB}{status}" for name, status in rows)

    def run_stage(self, listing: str, answer: str = "0", refused: str = "", other: tuple = ("", ""), end: str = ""):
        return self.sh(STAGE_SNIPPET, "lib", "runner", "preflight", LISTING=listing, ANSWER=answer, REFUSED=refused, OTHER_STACK=other[0], OTHER_ANSWER=other[1],
                       END=end, B1010_ACCOUNT=self.ACCOUNT, B1010_REGION=self.REGION)

    def stage(self, listing: str, answer: str = "0", refused: str = "", other: tuple = ("", "")):
        p = self.run_stage(listing, answer, refused, other)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        got = {}
        for line in p.stdout.splitlines():
            for key in ("STATE", "BAD", "LEFT", "REVIEW", "WORDS"):
                if line.startswith(key + " ") or line == key:
                    got[key] = line[len(key) + 1:]
        got["STACKS"] = p.stdout.split("STACKS-BEGIN\n", 1)[1].split("\nSTACKS-END", 1)[0]
        got["READS"] = [line.split()[4] for line in p.stdout.splitlines() if line.startswith("CALL cloudformation list-stack-resources")]
        got["CALLS"] = [line for line in p.stdout.splitlines() if line.startswith("CALL ")]
        return got

    def test_b1010_a_stack_that_holds_nothing_is_taken_out_of_the_list_and_the_stage_reads_by_the_others(self) -> None:
        cases = (
            ((("hamh-direct-network", "REVIEW_IN_PROGRESS"),), "none", ""),
            ((("hamh-direct-network", "CREATE_COMPLETE"), ("hamh-direct-data", "REVIEW_IN_PROGRESS")), "partial", "hamh-direct-network\tCREATE_COMPLETE"),
            ((("hamh-direct-network", "CREATE_COMPLETE"), ("hamh-direct-control", "UPDATE_COMPLETE"), ("hamh-direct-reports", "REVIEW_IN_PROGRESS")), "complete",
             "hamh-direct-network\tCREATE_COMPLETE\nhamh-direct-control\tUPDATE_COMPLETE"),
        )
        for rows, state, stacks in cases:
            with self.subTest(state=state):
                got = self.stage(self.listing(*rows))
                left = [name for name, status in rows if status == "REVIEW_IN_PROGRESS"]
                self.assertEqual((got["STATE"], got["LEFT"], got["REVIEW"], got["BAD"]), (state, " ".join(left), "", ""))
                self.assertEqual(got["STACKS"], stacks, "the list of the stage holds its other stacks, in their order")
                self.assertEqual(got["READS"], left, "one read for each stack in this state")
                self.assertEqual([c for c in got["CALLS"] if "delete-stack" in c], [])

    def test_b1010_the_read_has_the_arguments_of_the_read_of_the_runner_stack(self) -> None:
        got = self.stage(self.listing(("hamh-direct-network", "REVIEW_IN_PROGRESS")))
        self.assertIn("CALL cloudformation list-stack-resources --stack-name hamh-direct-network --query length(StackResourceSummaries) --output text", got["CALLS"])

    def test_b1010_an_answer_that_is_not_the_one_count_0_is_never_read_as_empty(self) -> None:
        console = f"in the CloudFormation console (account {self.ACCOUNT}, Region {self.REGION})"
        name = "hamh-direct-network"
        cases = (("3", HOLDS.format(name=name, count=3, account=self.ACCOUNT, region=self.REGION)),
                 ("0\n3", UNCLEAR.format(name=name, shown="0 3", account=self.ACCOUNT, region=self.REGION)),
                 ("", UNCLEAR.format(name=name, shown="nothing", account=self.ACCOUNT, region=self.REGION)),
                 ("None", UNCLEAR.format(name=name, shown="None", account=self.ACCOUNT, region=self.REGION)),
                 ("00", UNCLEAR.format(name=name, shown="00", account=self.ACCOUNT, region=self.REGION)))
        for answer, words in cases:
            with self.subTest(answer=answer):
                got = self.stage(self.listing((name, "REVIEW_IN_PROGRESS"), ("hamh-direct-data", "CREATE_COMPLETE")), answer=answer)
                self.assertEqual((got["STATE"], got["LEFT"], got["REVIEW"], got["BAD"]), ("broken", "", name, f"{name} REVIEW_IN_PROGRESS"))
                self.assertEqual(got["WORDS"], words)
                self.assertIn(console, got["WORDS"])
                self.assertEqual(got["STACKS"], f"{name}\tREVIEW_IN_PROGRESS\nhamh-direct-data\tCREATE_COMPLETE", "the stack stays in the list of the stage")

    def test_b1010_a_read_that_is_refused_is_never_read_as_empty(self) -> None:
        name = "hamh-direct-network"
        got = self.stage(self.listing((name, "REVIEW_IN_PROGRESS")), refused=DENIED)
        self.assertEqual((got["STATE"], got["LEFT"], got["REVIEW"]), ("broken", "", name))
        self.assertEqual(got["WORDS"], UNREAD.format(name=name, why=DENIED, account=self.ACCOUNT, region=self.REGION))

    def test_b1010_a_refusal_of_two_lines_is_named_on_one_line(self) -> None:
        name = "hamh-direct-network"
        got = self.stage(self.listing((name, "REVIEW_IN_PROGRESS")), refused=DENIED + "\nsecond line of the same error")
        self.assertEqual(got["WORDS"], UNREAD.format(name=name, why=DENIED + " second line of the same error", account=self.ACCOUNT, region=self.REGION))

    def test_b1010_the_first_stack_that_is_not_empty_is_the_one_that_is_named(self) -> None:
        rows = (("hamh-direct-network", "REVIEW_IN_PROGRESS"), ("hamh-direct-data", "REVIEW_IN_PROGRESS"))
        got = self.stage(self.listing(*rows), answer="2", other=("hamh-direct-data", "5"))
        self.assertEqual((got["STATE"], got["LEFT"], got["REVIEW"], got["BAD"]), ("broken", "", "hamh-direct-network", "hamh-direct-network REVIEW_IN_PROGRESS"))
        self.assertEqual(got["WORDS"], HOLDS.format(name="hamh-direct-network", count=2, account=self.ACCOUNT, region=self.REGION))
        self.assertEqual(got["READS"], ["hamh-direct-network", "hamh-direct-data"], "each is read once all the same")

    def test_b1010_the_end_of_a_run_for_each_answer_of_the_read(self) -> None:
        """`pf_stage_review_end` after `pf_stage`, as `full_run` calls it: nothing for a stack that holds nothing, exit 7 for a count above 0, exit 1 for an
        answer that is not one count and for a read that is refused. The stand-in account answers one count, so the other answers are played here."""
        name = "hamh-direct-network"
        console = f"in the CloudFormation console (account {self.ACCOUNT}, Region {self.REGION})"
        there = f"ook at the stack {console}: if it holds no resource and no one still needs its change set, delete it there, then run ./setup.sh --full again."
        made = ("A stack in this state was made by a change set that has not been executed (a deploy that was interrupted leaves a stack so). CloudFormation "
                "is not changing it, so setup did not wait for it. Nothing was changed.")
        p = self.run_stage(self.listing((name, "REVIEW_IN_PROGRESS")), answer="0", end="1")
        self.assertEqual((p.returncode, p.stdout.splitlines()[-1], p.stderr), (0, "WENT-ON", ""), "a stack that holds nothing ends nothing")
        cases = (
            ({"answer": "3"}, 7, [f"the stack {name} is REVIEW_IN_PROGRESS and holds resources (counted: 3)",
                                  "This one is not empty, so setup does not build on it. Nothing was changed.",
                                  f"Look at the stack {console} to see what it holds. Run ./setup.sh --full again when the stack has settled or is deleted."],
             ["could not read", "cloudformation:ListStackResources"]),
            ({"answer": "0\n3"}, 1, [f"could not read what the stack {name} holds (it is REVIEW_IN_PROGRESS): the count of its resources was asked for and the "
                                     "answer is not one number (the answer: 0 3)", made, "L" + there],
             ["holds resources", "counted:", "cloudformation:ListStackResources"]),
            ({"refused": DENIED}, 1, [f"could not read what the stack {name} holds (it is REVIEW_IN_PROGRESS): {DENIED}", made,
                                      "Check that your credentials may call cloudformation:ListStackResources, then run ./setup.sh --full again.", "Or l" + there],
             ["holds resources", "counted:", "is not one number"]),
        )
        for kw, code, wanted, unwanted in cases:
            with self.subTest(**kw):
                p = self.run_stage(self.listing((name, "REVIEW_IN_PROGRESS"), ("hamh-direct-data", "CREATE_COMPLETE")), end="1", **kw)
                self.assertEqual(p.returncode, code, p.stdout + p.stderr)
                self.assertNotIn("WENT-ON", p.stdout, "the run ends there")
                said = " ".join(p.stderr.split())
                for sentence in wanted:
                    self.assertIn(sentence, said)
                for words in unwanted + ["aws cloudformation", "delete-stack"]:
                    self.assertNotIn(words, said)
                self.assertEqual([c for c in p.stdout.splitlines() if c.startswith("CALL") and "delete-stack" in c], [])

    def test_b1010_each_stack_in_this_state_is_read_for_itself(self) -> None:
        rows = (("hamh-direct-network", "REVIEW_IN_PROGRESS"), ("hamh-direct-data", "REVIEW_IN_PROGRESS"), ("hamh-direct-control", "CREATE_COMPLETE"))
        got = self.stage(self.listing(*rows), other=("hamh-direct-data", "2"))
        self.assertEqual((got["STATE"], got["LEFT"], got["REVIEW"]), ("broken", "hamh-direct-network", "hamh-direct-data"))
        self.assertEqual(got["STACKS"], "hamh-direct-data\tREVIEW_IN_PROGRESS\nhamh-direct-control\tCREATE_COMPLETE")
        both = self.stage(self.listing(*rows))
        self.assertEqual((both["STATE"], both["LEFT"], both["REVIEW"]), ("complete", "hamh-direct-network hamh-direct-data", ""))

    def test_b1010_a_stack_that_is_being_changed_beside_it_still_makes_the_stage_deploying(self) -> None:
        got = self.stage(self.listing(("hamh-direct-network", "UPDATE_IN_PROGRESS"), ("hamh-direct-data", "REVIEW_IN_PROGRESS")))
        self.assertEqual((got["STATE"], got["BAD"], got["LEFT"]), ("deploying", "hamh-direct-network UPDATE_IN_PROGRESS", "hamh-direct-data"))
        self.assertEqual(got["READS"], ["hamh-direct-data"], "a stack that is being changed is not read")

    def test_b1010_only_a_stack_with_the_stage_s_prefix_is_read(self) -> None:
        # the list asks for the stage's prefix; a row of another name that a list returned all the same is not read and not touched
        got = self.stage(self.listing(("other-app", "REVIEW_IN_PROGRESS"), ("hamh-directory-x", "REVIEW_IN_PROGRESS"), ("hamh-direct-network", "CREATE_COMPLETE")))
        self.assertEqual(got["READS"], [])
        self.assertEqual(got["LEFT"], "")

    def test_b1010_no_stack_in_this_state_means_no_read(self) -> None:
        for status in ("CREATE_IN_PROGRESS", "ROLLBACK_COMPLETE", "UPDATE_COMPLETE_CLEANUP_IN_PROGRESS", "DELETE_FAILED", "CREATE_COMPLETE"):
            with self.subTest(status=status):
                got = self.stage(self.listing(("hamh-direct-network", status)))
                self.assertEqual(got["READS"], [])
                self.assertEqual((got["LEFT"], got["REVIEW"]), ("", ""))


# `td_busy` with a stand-in for setup's call function: every call is printed, the read of what a stack holds answers ANSWER or is refused with REFUSED,
# and the deploy lock reads as free. The stage is one settled stack and one stack in REVIEW_IN_PROGRESS.
TEARDOWN_BUSY_SNIPPET = r"""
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
rn_lock_build_line() { RN_LOCK_LINE=""; RN_LOCK_TEXT=""; return 0; }
STAGE=direct
ACCOUNT=$B1010_ACCOUNT
REGION=$B1010_REGION
TD_STACKS="hamh-direct-data${TAB}CREATE_COMPLETE${NL}$B1010_NAME${TAB}REVIEW_IN_PROGRESS${NL}"
td_busy
printf 'LEFT-EMPTY[%s]\n' "$TD_LEFT_EMPTY"
printf 'WENT-ON\n'
"""


class TeardownBusyCase(HelperCase):
    """`td_busy` at the level of the helper: what each answer of the read of what a stack in REVIEW_IN_PROGRESS holds makes of a teardown. The stand-in
    account always answers one count; here the read answers what it does not: more than one line, nothing, a word, a number with a leading 0. Only the
    whole answer 0 lets teardown go on and puts the stack on its list of empty stacks (TD_LEFT_EMPTY, which its plan and its delete pass read). Every
    other answer ends teardown there, before its plan, and no delete call is made."""

    FILES = ("lib", "json", "accounts", "state", "client", "runner", "preflight", "full", "status", "teardown")
    NAME = "hamh-direct-security"

    def busy(self, answer: str = "0", refused: str = ""):
        return self.sh(TEARDOWN_BUSY_SNIPPET, *self.FILES, ANSWER=answer, REFUSED=refused, B1010_ACCOUNT=self.ACCOUNT, B1010_REGION=self.REGION,
                       B1010_NAME=self.NAME)

    def assert_ended_there(self, p, code: int) -> str:
        self.assertEqual(p.returncode, code, p.stdout + p.stderr)
        self.assertNotIn("WENT-ON", p.stdout, "teardown ends there, before its plan")
        self.assertNotIn("LEFT-EMPTY", p.stdout, "nothing is put on teardown's list of empty stacks")
        calls = [line for line in p.stdout.splitlines() if line.startswith("CALL ")]
        self.assertEqual(calls, [f"CALL cloudformation list-stack-resources --stack-name {self.NAME} --query length(StackResourceSummaries) --output text"],
                         "the one read of what the stack holds, and no other call: no delete call is made")
        return " ".join(p.stderr.split())

    def test_b1010_the_whole_answer_0_lets_teardown_go_on_and_names_the_stack_as_empty(self) -> None:
        p = self.busy("0")
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIn(f"LEFT-EMPTY[ {self.NAME}]", p.stdout)
        self.assertIn("WENT-ON", p.stdout)
        reads = [line for line in p.stdout.splitlines() if line.startswith("CALL cloudformation list-stack-resources")]
        self.assertEqual(reads, [f"CALL cloudformation list-stack-resources --stack-name {self.NAME} --query length(StackResourceSummaries) --output text"])
        self.assertEqual([line for line in p.stdout.splitlines() if "delete-stack" in line], [], "td_busy itself deletes nothing")

    def test_b1010_an_answer_that_is_not_one_count_ends_teardown_with_exit_1_and_nothing_is_taken_for_empty(self) -> None:
        # the first four are the answers a reviewer played against the reviewed head; the others are more answers of the same kind (the run's words are
        # compared as one line of single spaces, so the answer of a space and 0 is shown as 0 here)
        for answer, shown in (("0\n3", "0 3"), ("", "nothing"), ("None", "None"), ("00", "00"), ("0\n0", "0 0"), ("-0", "-0"), (" 0", "0"), ("0.0", "0.0"),
                              ("zero", "zero")):
            with self.subTest(answer=answer):
                said = self.assert_ended_there(self.busy(answer), 1)
                self.assertIn(f"could not read what the stack {self.NAME} holds (it is REVIEW_IN_PROGRESS): the count of its resources was asked for and the "
                              f"answer is not one number (the answer: {shown})", said)
                self.assertIn("CloudFormation is not changing it, so teardown did not wait for it. Nothing is deleted.", said)
                self.assertIn(f"in the CloudFormation console (account {self.ACCOUNT}, Region {self.REGION})", said)

    def test_b1010_a_count_above_0_ends_teardown_with_exit_7_and_a_refused_read_with_exit_1(self) -> None:
        for count in ("4", "1", "120"):
            with self.subTest(count=count):
                said = self.assert_ended_there(self.busy(count), 7)
                self.assertIn(f"the stack {self.NAME} is REVIEW_IN_PROGRESS and holds resources (counted: {count})", said)
                self.assertIn("This one is not empty, so teardown does not go on. Nothing is deleted.", said)
        denied = "An error occurred (AccessDenied) when calling the ListStackResources operation: this identity may not list the stack's resources"
        said = self.assert_ended_there(self.busy(refused=denied), 1)
        self.assertIn(f"could not read what the stack {self.NAME} holds (it is REVIEW_IN_PROGRESS): {denied}", said)
        self.assertIn("CloudFormation is not changing it, so teardown did not wait for it. Nothing is deleted.", said)


# `td_read_stacks` with a stand-in for setup's call function: every call is printed, the list of the stacks named like the stage's answers LISTING and
# the read of the tags a stack shows answers TAGS, or is refused with REFUSED.
TEARDOWN_READ_SNIPPET = r"""
say() { printf '%s\n' "$*"; }
warn() { printf 'WARN %s\n' "$*"; }
log_line() { :; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_ERR=""
  AWS_RC=0
  case "$1 $2" in
    "cloudformation list-stacks") AWS_OUT=$LISTING ;;
    "cloudformation describe-stacks")
      if [ -n "$REFUSED" ]; then AWS_OUT=""; AWS_ERR=$REFUSED; AWS_RC=254; return 254; fi
      AWS_OUT=$TAGS ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
STAGE=direct
td_use_generation "$B1010_GEN"
TD_PLAN_CUT=$CUT
TD_PLAN_STACKS=$PLANNED
TD_WARNED_SEEN=""
TD_UNREAD_RUN=""
td_read_stacks
if [ -n "${AGAIN-}" ]; then
  # a second read in the same shell, as teardown reads again for its delete pass and for its result: the tags answer TAGS_AGAIN this time
  TAGS=$TAGS_AGAIN
  td_read_stacks
fi
printf 'STACKS-BEGIN\n%s\nSTACKS-END\n' "$TD_STACKS"
printf 'FOREIGN-BEGIN\n%s\nFOREIGN-END\n' "$TD_FOREIGN"
printf 'BARE[%s]\n' "${TD_LEFT_BARE-}"
"""

# `td_plan` over a list of stacks, with teardown's list of empty stacks (TD_LEFT_EMPTY) and, when BARE is given, its list of the names taken without a
# tag (TD_LEFT_BARE); without BARE that list is as the file itself declares it. Only the lines of the plan that name a stack are printed.
TEARDOWN_PLAN_SNIPPET = r"""
say() { printf '%s\n' "$*"; }
warn() { printf 'WARN %s\n' "$*"; }
STAGE=direct
ACCOUNT=$B1010_ACCOUNT
REGION=$B1010_REGION
td_use_generation current
TD_STACKS="hamh-direct-data${TAB}CREATE_COMPLETE${NL}hamh-direct-security${TAB}REVIEW_IN_PROGRESS${NL}hamh-direct-network${TAB}REVIEW_IN_PROGRESS${NL}"
TD_STACKS="${TD_STACKS}hamh-direct-control${TAB}REVIEW_IN_PROGRESS${NL}"
TD_LEFT_EMPTY=" hamh-direct-security hamh-direct-network"
[ -z "${BARE-}" ] || TD_LEFT_BARE=$BARE
td_plan | grep -E '^ +stack '
"""


class TeardownReadCase(HelperCase):
    """`td_read_stacks` at the level of the helper: which rows of the list of stacks named like the stage's are the stage's own (TD_STACKS), which
    are another's (TD_FOREIGN) and which were taken without a tag (TD_LEFT_BARE). It plays the answers of the tag read that the stand-in account
    does not give. The read itself makes no call but the list and one read of the tags of each row."""

    FILES = ("lib", "json", "accounts", "state", "client", "runner", "preflight", "full", "status", "teardown")
    PROJECT = setup_fake_aws.PROJECT_TAGS["project"]
    OURS = f"project\t{PROJECT}\nstage\tdirect"
    REASON = f"it has the name of a stage stack but not the tags project={PROJECT} and stage=direct"
    RIP = "REVIEW_IN_PROGRESS"

    def read(self, rows, tags: str = "", refused: str = "", cut: str = "0", planned: str = "", gen: str = "current", again=None) -> dict:
        listing = "\n".join(f"{name}\t{status}" for name, status in rows)
        more = {} if again is None else {"AGAIN": "1", "TAGS_AGAIN": again}
        p = self.sh(TEARDOWN_READ_SNIPPET, *self.FILES, LISTING=listing, TAGS=tags, REFUSED=refused, CUT=cut, PLANNED=planned, B1010_GEN=gen, **more)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        out = p.stdout
        stacks = [line.split("\t")[0] for line in out.split("STACKS-BEGIN\n", 1)[1].split("\nSTACKS-END", 1)[0].splitlines() if line]
        foreign = {}
        for line in out.split("FOREIGN-BEGIN\n", 1)[1].split("\nFOREIGN-END", 1)[0].splitlines():
            if line:
                foreign[line.split("\t")[0]] = line.split("\t")[2]
        bare = out.split("BARE[", 1)[1].split("]", 1)[0].split()
        calls = [line[len("CALL "):] for line in out.splitlines() if line.startswith("CALL ")]
        return {"stacks": stacks, "foreign": foreign, "bare": bare, "calls": calls, "warn": [line for line in out.splitlines() if line.startswith("WARN ")]}

    def assert_only_reads(self, got: dict, *names: str) -> None:
        """The calls are the list and one read of the tags for each named row; nothing is read for what it holds and nothing is deleted."""
        self.assertEqual(len(got["calls"]), 1 + len(names), got["calls"])
        self.assertTrue(got["calls"][0].startswith("cloudformation list-stacks "), got["calls"])
        self.assertEqual(got["calls"][1:], [f"cloudformation describe-stacks --stack-name {name} --query Stacks[0].Tags[].[Key,Value] --output text"
                                            for name in names])

    def test_b1010_each_of_the_nine_in_review_that_shows_no_tag_is_the_stage_s_own(self) -> None:
        for short in NINE:
            name = f"hamh-direct-{short}"
            # nothing, a line break, and the word the AWS CLI prints for no value
            for tags in ("", "\n", "None"):
                with self.subTest(name=name, tags=tags):
                    got = self.read([(name, self.RIP)], tags=tags)
                    self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([name], {}, [name]))
                    self.assert_only_reads(got, name)

    def test_b1010_any_tag_that_is_not_the_stage_s_pair_keeps_the_stack_another_s(self) -> None:
        name = "hamh-direct-network"
        for tags in ("owner\tsomebody-else", f"project\t{self.PROJECT}", "stage\tdirect", "project\tanother-project\nstage\tdirect",
                     f"project\t{self.PROJECT}\nstage\tprod", "aws:cloudformation:stack-name\tsomething", "None\tNone"):
            with self.subTest(tags=tags):
                got = self.read([(name, self.RIP)], tags=tags)
                self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([], {name: self.REASON}, []))
                self.assert_only_reads(got, name)

    def test_b1010_the_stage_s_tags_make_a_stack_the_stage_s_own_in_this_state_as_in_every_other(self) -> None:
        for name, status in (("hamh-direct-network", self.RIP), ("hamh-direct-reports", self.RIP), ("hamh-direct-network", "CREATE_COMPLETE")):
            with self.subTest(name=name, status=status):
                got = self.read([(name, status)], tags=self.OURS)
                self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([name], {}, []), "the stage's own by its tags, and not taken without a tag")

    def test_b1010_tags_that_cannot_be_read_never_make_a_stack_the_stage_s(self) -> None:
        name = "hamh-direct-network"
        got = self.read([(name, self.RIP)], refused="An error occurred (AccessDenied) when calling the DescribeStacks operation: not allowed to read it")
        self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([], {name: "its tags could not be read"}, []))

    def test_b1010_only_the_state_review_in_progress_is_taken_without_a_tag(self) -> None:
        name = "hamh-direct-network"
        for status in ("CREATE_COMPLETE", "CREATE_IN_PROGRESS", "ROLLBACK_COMPLETE", "CREATE_FAILED", "DELETE_FAILED", "DELETE_IN_PROGRESS",
                       "UPDATE_ROLLBACK_IN_PROGRESS", "IMPORT_IN_PROGRESS", "REVIEW_IN_PROGRESS_2", "IN_REVIEW_IN_PROGRESS"):
            with self.subTest(status=status):
                got = self.read([(name, status)])
                self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([], {name: self.REASON}, []))

    def test_b1010_only_the_exact_names_of_the_nine_are_taken_without_a_tag(self) -> None:
        for name in ("hamh-direct-reports", "hamh-direct-network-2", "hamh-direct-networks", "hamh-direct-net", "hamh-direct-", "hamh-direct-Network",
                     "hamh-direct-network ", "hamh-direct-data-network"):
            with self.subTest(name=name):
                got = self.read([(name, self.RIP)])
                self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([], {name: self.REASON}, []))
        # a row whose name does not begin with the stage's prefix is no row of the stage: its tags are not even read
        for name in ("hamh-directory-network", "hamh-prod-network", "other-app-network", "hamh-direct", "network"):
            with self.subTest(name=name):
                got = self.read([(name, self.RIP)])
                self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([], {}, []))
                self.assert_only_reads(got)

    def test_b1010_each_row_is_judged_for_itself(self) -> None:
        rows = [("hamh-direct-network", self.RIP), ("hamh-direct-reports", self.RIP), ("hamh-direct-data", "CREATE_COMPLETE"), ("hamh-direct-control", self.RIP)]
        got = self.read(rows)
        self.assertEqual(got["stacks"], ["hamh-direct-network", "hamh-direct-control"])
        self.assertEqual(got["bare"], ["hamh-direct-network", "hamh-direct-control"])
        self.assertEqual(got["foreign"], {"hamh-direct-reports": self.REASON, "hamh-direct-data": self.REASON})
        self.assert_only_reads(got, *[name for name, _ in rows])

    def test_b1010_a_stack_that_appears_after_the_confirmed_plan_is_not_taken(self) -> None:
        name = "hamh-direct-network"
        late = self.read([(name, self.RIP)], cut="1", planned="hamh-direct-data ")
        self.assertEqual((late["stacks"], late["foreign"], late["bare"]), ([], {}, []), "the confirmed plan is the limit of what is deleted")
        self.assertEqual(late["warn"], [f"WARN the stack {name} appeared after the plan was confirmed and is not touched; run ./setup.sh --teardown again "
                                        "to see it in a plan"])
        planned = self.read([(name, self.RIP)], cut="1", planned=f"hamh-direct-data {name} ")
        self.assertEqual((planned["stacks"], planned["foreign"], planned["bare"], planned["warn"]), ([name], {}, [name], []))

    def test_b1010_each_read_of_the_stacks_starts_its_lists_anew(self) -> None:
        name = "hamh-direct-network"
        # read without a tag, then read again with the stage's tags: the name is the stage's by its tags and no longer one taken without a tag
        got = self.read([(name, self.RIP)], again=self.OURS)
        self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([name], {}, []))
        # read without a tag, then read again with other tags: the name is another's and stands on neither list of the stage
        got = self.read([(name, self.RIP)], again="owner\tsomebody-else")
        self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([], {name: self.REASON}, []))
        # read twice without a tag: the name stands once on each list
        got = self.read([(name, self.RIP)], again="")
        self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([name], {}, [name]))

    def plan_lines(self, bare: str = "") -> list:
        p = self.sh(TEARDOWN_PLAN_SNIPPET, *self.FILES, BARE=bare, B1010_ACCOUNT=self.ACCOUNT, B1010_REGION=self.REGION)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertEqual(p.stderr, "", "the plan reads no variable that is not set")
        return [" ".join(line.split()) for line in p.stdout.splitlines()]

    def test_b1010_the_plan_line_of_a_stack_follows_the_list_of_empty_stacks_and_the_list_of_the_names_taken_without_a_tag(self) -> None:
        settled = "stack hamh-direct-data (CREATE_COMPLETE)"
        unread = "stack hamh-direct-control (REVIEW_IN_PROGRESS)"
        # the list of the names taken without a tag as the file itself declares it: no line says that a stack shows no tag
        self.assertEqual(self.plan_lines(), [settled, TEARDOWN_PLAN.format(name="hamh-direct-security"), TEARDOWN_PLAN.format(name="hamh-direct-network"), unread])
        # one of the two empty stacks was taken without a tag: its line says so, and only its line
        self.assertEqual(self.plan_lines(" hamh-direct-network"),
                         [settled, TEARDOWN_PLAN.format(name="hamh-direct-security"), TEARDOWN_PLAN_BARE.format(name="hamh-direct-network"), unread])
        # a name on that list that is not on the list of empty stacks keeps the line of its state
        self.assertEqual(self.plan_lines(" hamh-direct-network hamh-direct-control hamh-direct-data"),
                         [settled, TEARDOWN_PLAN.format(name="hamh-direct-security"), TEARDOWN_PLAN_BARE.format(name="hamh-direct-network"), unread])

    def test_b1010_under_the_previous_names_the_nine_are_taken_the_same_way(self) -> None:
        for short in NINE:
            name = setup_fake_aws.leg(f"hamh-direct-{short}")
            with self.subTest(name=name):
                got = self.read([(name, self.RIP)], gen="legacy")
                self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([name], {}, [name]))
        # a name of the other generation is no row of the generation in use
        got = self.read([("hamh-direct-network", self.RIP)], gen="legacy")
        self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([], {}, []))
        got = self.read([(setup_fake_aws.leg("hamh-direct-network"), self.RIP)])
        self.assertEqual((got["stacks"], got["foreign"], got["bare"]), ([], {}, []))


class StandInCase(StageBase):
    """What the stand-in AWS CLI plays for these cases: a delete call for a stack in REVIEW_IN_PROGRESS removes the stack (a run in a test account on
    2026-11-30 showed that the service takes the call and that the stack is gone by its name at once), and every other state that ends in _IN_PROGRESS but
    DELETE_IN_PROGRESS still refuses the call."""

    def aws(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run([str(self.stub / "aws"), "--region", self.REGION, *args], capture_output=True, text=True, env=self.env(),  # nosec B603: argument list
                              timeout=limit(60), stdin=subprocess.DEVNULL)

    def test_b1010_the_stand_in_takes_a_delete_for_a_stack_that_was_left_in_review(self) -> None:
        self.seed()
        p = self.aws("cloudformation", "delete-stack", "--stack-name", NETWORK)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        self.assertIsNone(self.state_of(), "the stack is gone")

    def test_b1010_the_stand_in_still_refuses_a_delete_for_a_stack_that_is_being_changed(self) -> None:
        for status in ("CREATE_IN_PROGRESS", "UPDATE_IN_PROGRESS", "UPDATE_ROLLBACK_IN_PROGRESS", "IMPORT_IN_PROGRESS"):
            with self.subTest(status=status):
                self.seed(status=status)
                p = self.aws("cloudformation", "delete-stack", "--stack-name", NETWORK)
                self.assertEqual(p.returncode, 254, p.stdout + p.stderr)
                self.assertIn(f"Stack [{NETWORK}] cannot be deleted while in status {status}", p.stderr)
                self.assertEqual(self.state_of(), status, "the stack is as it was")

    def test_b1020_the_stand_in_ends_every_delete_of_a_stack_in_delete_failed_when_the_scenario_says_so(self) -> None:
        self.set_scenario(delete_fails=[SECURITY])
        self.seed(SECURITY, "CREATE_COMPLETE", resources=LEFT_QUEUE)
        for call in (1, 2):
            with self.subTest(call=call):
                p = self.aws("cloudformation", "delete-stack", "--stack-name", SECURITY)
                self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
                stack = self.world()["stacks"].get(SECURITY) or {}
                self.assertEqual((stack.get("status"), stack.get("failed")), ("DELETE_FAILED", [["LeftQueue", "AWS::SQS::Queue", LEFT_QUEUE[0]["id"]]]),
                                 "the call is taken, the delete fails on the stack's first resource, and the stack stays")


if __name__ == "__main__":
    unittest.main()
