"""A runner stack that an interrupted deploy left in REVIEW_IN_PROGRESS, on a stage that is deployed, driven without a terminal against the stand-in AWS CLI.

`aws cloudformation deploy` makes a change set and then executes it. A deploy of the runner stack `hamh-setup-runner` that ends between its two
steps leaves the stack in REVIEW_IN_PROGRESS, without a template, a resource or an output, and nothing changes it. On a stage that is not deployed
the next setup installs its runner onto that stack (test_setup_b999_stack_in_review.py). On a DEPLOYED stage no runner is installed:

- `./setup.sh --full` builds nothing there and removes a runner that an earlier setup left. Before this change it took the stack for such a
  runner: it said that the runner is removed, tried to empty a bucket that the stack does not have, printed RETAINED and ended with exit 8, on
  every run, because no call was ever made for the stack;
- `./setup.sh --status` and `./setup.sh --doctor` named the stack as a runner that is still installed, with "bucket none" and the authority of
  the CDK roles.

These cases pin what they do now:

- a stack in that state that holds no resource is no runner. The full setup reads it once, names it by its state in one sentence, says nothing of
  a removal, empties no bucket, deletes no stack, takes no lock and ends with 0; its preflight says the same sentence; status and doctor name the
  stack by its state (`LeftEmptyCase`);
- a stack in that state that holds a resource, or whose resources cannot be read, is never treated as empty. The full setup ends at once, with
  exit 5 or exit 1 and the sentences of the run that installs a runner, before a word about the stage and the client. Status and doctor are
  reads: they name what they read, or what they could not read, on the runner's line and go on with their other lines and their own exit code
  (`NotEmptyCase`);
- a runner stack in every other state keeps what it had: a runner that an earlier setup left is removed, `--keep-runner` keeps it, a bucket that
  cannot be emptied is RETAINED with exit 8, and status and doctor say the sentence about a runner that is still installed (`UnchangedCase`).

The stand-in plays the state as CloudFormation documents it: a stack that a test seeds with the status alone has no output, stays in the state at
every look and holds no resource. `WordsCase` and `StaysCase` play, at the level of the helper, the answers that the stand-in account does not give:
the runner's line of `--status` and `--doctor`, and the read of a run that installs no runner.

A run that installs a runner and ends before its own deploy of the runner stack (the deploy lock could not be taken) said that the runner stack stays
installed. It reads the stack now and says of one that holds no resource that no runner is installed; a stack that holds a resource, or that cannot be
read, a runner that an earlier setup left and a runner that this run installed keep the sentence they had (`EndsEarlyCase`, `InstalledFirstCase`).
"""

from __future__ import annotations

import unittest

import test_setup_b999_stack_in_review as b999
from setup_full_support import is_mutating
from test_setup_full_units import HelperCase
from test_setup_update_guard import UpdateBase

RUNNER = "hamh-setup-runner"
LEFT_RESOURCE = [{"logical": "LeftBucket", "type": "AWS::S3::Bucket", "id": "left-by-something-else"}]
DENIED = "An error occurred (AccessDenied) when calling the ListStackResources operation: this identity may not list the stack's resources"
THROTTLED = "An error occurred (Throttling) when calling the DescribeStacks operation: Rate exceeded"
READ = ["cloudformation", "list-stack-resources", "--stack-name", RUNNER, "--query", "length(StackResourceSummaries)", "--output", "text"]
EMPTIES_A_BUCKET = (["s3api", "list-object-versions"], ["s3api", "delete-objects"], ["s3", "rm"])
REMOVED_LATER = "The runner from an earlier setup is removed once the client is in place (--keep-runner keeps it)."
STILL_INSTALLED = f"the runner stack {RUNNER} is still installed in account"
AUTHORITY = "runs commands with the authority of the CDK roles through it"
INSTALLS_LATER = "Before setup installs the runner, it reads what the stack holds."
MADE = "a change set was made for it and has not been executed"
# the full setup and its preflight: one sentence for a stack that was read as empty
LEFT_EMPTY = (f"The stack {RUNNER} is REVIEW_IN_PROGRESS and holds no resource: {MADE} (a deploy that was interrupted leaves a stack so). It is not a "
              "runner, so nothing is removed and no stack is deleted; the next setup that installs a runner makes the stack.")
# the runner's line of --status and --doctor
NOT_INSTALLED = (f"not installed: the stack {RUNNER} is REVIEW_IN_PROGRESS and holds no resource. A change set was made for it and has not been executed "
                 "(a deploy that was interrupted leaves a stack so). Nothing needs to be removed: the next setup that installs a runner makes the stack.")
HOLDS = (f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: {{count}}). A stack in this state normally holds nothing: {MADE}. "
         "Look at the stack in the CloudFormation console (account {account}, Region {region}) to see what it holds.")
UNREAD = (f"the stack {RUNNER} is REVIEW_IN_PROGRESS, and setup could not read what it holds: {{why}}. A stack in this state normally holds nothing: "
          f"{MADE}. Check that your credentials may call cloudformation:ListStackResources, or look at the stack in the CloudFormation console "
          "(account {account}, Region {region}).")
# `rn_runner_words` with a stand-in for setup's call function: every call is printed, the look at the stack answers STATE and the read of its
# resources answers ANSWER. The stand-in account answers one count, so an answer that is not one count is played here.
WORDS_SNIPPET = r'''
say() { printf '%s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_ERR=""
  AWS_RC=0
  case "$1 $2" in
    "cloudformation describe-stacks") AWS_OUT=$STATE ;;
    "cloudformation list-stack-resources")
      if [ -n "$REFUSED" ]; then AWS_OUT=""; AWS_ERR=${REFUSED#without a word}; AWS_RC=254; return 254; fi
      AWS_OUT=$ANSWER ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
ACCOUNT=$B1012_ACCOUNT
REGION=$B1012_REGION
STAGE_STATE=complete
RN_EXISTS=1
RN_BUCKET=$BUCKET
rn_runner_words
printf 'WORDS %s\n' "$RN_RUNNER_WORDS"
'''
# `rn_runner_left_empty`, the read of a run that installs no runner, with the same stand-in for setup's call function. KNOWN is the state as the look
# before the confirmation left it (the runner route); without it the function looks at the stack itself (the local route).
STAYS_SNIPPET = r'''
say() { printf '%s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_ERR=""
  AWS_RC=0
  case "$1 $2" in
    "cloudformation describe-stacks") AWS_OUT=REVIEW_IN_PROGRESS ;;
    "cloudformation list-stack-resources") AWS_OUT=$ANSWER ;;
    *) AWS_OUT="" ;;
  esac
  return 0
}
ACCOUNT=$B1012_ACCOUNT
REGION=$B1012_REGION
STAGE_STATE=complete
RN_EXISTS=1
RN_BUCKET=""
RN_RUNNER_STATE=$KNOWN
if rn_runner_left_empty; then printf 'RETURNED 0\n'; else printf 'RETURNED %s\n' "$?"; fi
'''


class DeployedBase(UpdateBase):
    """A stage that a full setup deployed (the runner of that setup is gone), then one stack seeded, then the run under test."""

    STATUS = ("--status", "--profile", "work", "--region", "us-east-1")
    DOCTOR = ("--doctor", "--profile", "work", "--region", "us-east-1")

    def setUp(self) -> None:
        super().setUp()
        self.deployed()
        self.mark = len(self.calls())

    def seed_stack(self, **kw) -> None:
        w = self.open_world()
        w.w["stacks"][RUNNER] = {"outputs": {}, **kw}
        w.save()

    def seed_runner(self) -> None:
        w = self.open_world()
        w.make_runner()
        w.save()

    LOCAL = ("--full", "--build-on", "local", "--profile", "work", "--region", "us-east-1", "--yes", "--acknowledge-costs")

    def local_tools(self) -> None:
        """The programs the local route asks for before it reads anything. This run builds nothing, so each only has to be there."""
        for tool in ("cargo", "cargo-zigbuild", "zig", "node", "docker", "python3"):
            self.write_stub(tool, "#!/bin/sh\nexit 0\n")

    def no_runner_stack(self) -> None:
        w = self.open_world()
        w.w["stacks"].pop(RUNNER, None)
        w.save()

    @staticmethod
    def said(p) -> str:
        """Everything the run printed, as one line of single spaces."""
        return " ".join((p.stdout + p.stderr).split())

    def later(self, *words: str) -> list:
        """The calls since the mark (the stage's deploy, or a later moment a test sets) that begin with `words`."""
        return [c for c in self.normalized_calls()[self.mark:] if c[: len(words)] == list(words)]

    def assert_not_named_as_a_runner(self, said: str) -> None:
        self.assertNotIn(STILL_INSTALLED, said, "no runner is installed by a stack in this state")
        self.assertNotIn("bucket none", said, "a stack in this state has no bucket")
        self.assertNotIn(AUTHORITY, said, "a stack in this state has no CodeBuild project that anyone could start")
        self.assertNotIn(REMOVED_LATER, said, "nothing of a stack in this state is removed")
        self.assertNotIn("Removing the runner stack", said)
        self.assertNotIn("RETAINED", said)

    def assert_nothing_removed(self, reads: int = 1) -> None:
        """The record of calls since the mark: no delete-stack call, no call that empties a bucket, no deploy and no other change; the stack is
        as it was, and what it holds was read `reads` times, with the arguments of the one read."""
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "no delete-stack call")
        self.assertEqual([c for c in self.later() if c[:2] in EMPTIES_A_BUCKET], [], "no call that empties a bucket")
        self.assertEqual(self.later("cloudformation", "deploy"), [], "no deploy")
        self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "the run changed nothing in the account")
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [READ] * reads, "the reads of what the stack holds")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "REVIEW_IN_PROGRESS", "the stack is as it was")

    def label(self, command: tuple) -> str:
        return "  runner:   " if command == self.STATUS else "WARN runner "

    def runner_line(self, p, command: tuple) -> str:
        """The runner's line of --status (`  runner:   ...`) or of --doctor (`WARN runner ...`), without its label."""
        lines = [line[len(self.label(command)):] for line in p.stdout.splitlines() if line.startswith(self.label(command))]
        self.assertEqual(len(lines), 1, self.out(p))
        return lines[0]

    def read_names_it(self, command: tuple, want: str, **stack) -> None:
        """--status and --doctor are reads. With the stack seeded they print `want` on the runner's line; the lines after it and the exit code are
        those of the same command without the stack; nothing is removed, and what the stack holds is read once."""
        self.no_runner_stack()
        before = self.run_full(*command)
        self.seed_stack(status="REVIEW_IN_PROGRESS", **stack)
        self.mark = len(self.calls())
        p = self.run_full(*command)
        self.assertEqual(self.runner_line(p, command), want)
        self.assert_not_named_as_a_runner(self.said(p))
        lines = p.stdout.splitlines()
        at = next(n for n, line in enumerate(lines) if line.startswith(self.label(command)))
        rest = lines[at + 1:]
        self.assertTrue(rest, "the runner's line is not the last one: the read goes on\n" + self.out(p))
        self.assertEqual(rest, before.stdout.splitlines()[-len(rest):], "the lines after it are those of the same command without the stack")
        self.assertEqual(p.returncode, before.returncode, "and so is the exit code:\n" + self.out(p))
        self.assert_nothing_removed()


class LeftEmptyCase(DeployedBase):
    """The stack holds no resource: it is no runner. Nothing of it is removed, and every command names it by its state."""

    def test_b1012_a_full_setup_on_a_deployed_stage_names_the_stack_once_and_ends_with_0(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.ARGS)
        said = self.said(p)
        self.assertIn("already deployed", said, "TRIGGER PRESENT: the stage is deployed, so this run builds nothing and installs no runner")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(LEFT_EMPTY), 1, self.out(p))
        self.assertEqual(said.count("REVIEW_IN_PROGRESS"), 1, "the stack is named once:\n" + self.out(p))
        self.assert_not_named_as_a_runner(said)
        self.assertNotIn(INSTALLS_LATER, said, "this run installs no runner")
        self.assertNotIn("the runner could not be removed", said)

    def test_b1012_the_full_setup_reads_the_stack_once_and_removes_nothing(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_nothing_removed()
        self.assertEqual(self.later("ssm", "put-parameter"), [], "no deploy lock is taken: nothing is removed")
        self.assertFalse((self.receipt() if self.receipt_path().is_file() else {}).get("retained"), "the receipt names nothing as retained")
        # the next status has nothing retained to report
        q = self.run_full(*self.STATUS)
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertNotIn("RETAINED", q.stdout)

    def test_b1012_a_preflight_on_a_deployed_stage_says_the_same_sentence(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.ARGS, "--preflight-only")
        said = self.said(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(LEFT_EMPTY), 1, self.out(p))
        self.assertEqual(said.count("REVIEW_IN_PROGRESS"), 1, "the stack is named once:\n" + self.out(p))
        self.assert_not_named_as_a_runner(said)
        self.assertNotIn(INSTALLS_LATER, said)
        self.assert_nothing_removed()

    def test_b1012_the_local_route_names_the_stack_too(self) -> None:
        # the local route makes no look at the runner stack before the confirmation, so the state is looked at where the stack is read
        self.local_tools()
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.LOCAL)
        said = self.said(p)
        self.assertIn("already deployed", said, "TRIGGER PRESENT: the stage is deployed\n" + self.out(p))
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(LEFT_EMPTY), 1, self.out(p))
        self.assert_not_named_as_a_runner(said)
        self.assert_nothing_removed()

    def test_b1012_status_and_doctor_name_the_stack_by_its_state(self) -> None:
        for command in (self.STATUS, self.DOCTOR):
            with self.subTest(command=command[0]):
                self.read_names_it(command, NOT_INSTALLED)


class NotEmptyCase(DeployedBase):
    """The stack holds a resource, or what it holds cannot be read: it is never treated as empty."""

    def assert_ended_before_the_client(self, p) -> None:
        said = self.said(p)
        self.assertNotIn("is REVIEW_IN_PROGRESS and holds no resource", said, "the stack was not read as empty")
        self.assertNotIn("already deployed", said, "the run ends before it says a word about the stage and the client")
        self.assertNotIn("Preflight finished", said)
        self.assert_not_named_as_a_runner(said)
        self.assertIn(f"in the CloudFormation console (account {self.ACCOUNT}, Region {self.REGION})", said)
        self.assertNotIn("aws cloudformation", said, "no command to type")
        self.assert_nothing_removed()

    def test_b1012_a_full_setup_ends_at_once_for_a_stack_that_holds_a_resource(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS", resources=LEFT_RESOURCE)
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 5, self.out(p))
        said = " ".join(p.stderr.split())
        self.assertIn(f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", said)
        self.assertIn("so setup did not make the stack and changed nothing in it", said)
        self.assertIn("--full again when the stack has settled or is deleted", said)
        self.assert_ended_before_the_client(p)

    def test_b1012_a_full_setup_ends_at_once_for_a_stack_whose_resources_cannot_be_read(self) -> None:
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {RUNNER}", "exit": 254, "stderr": DENIED}])
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 1, self.out(p))
        said = " ".join(p.stderr.split())
        self.assertIn(f"could not read what the stack {RUNNER} holds (it is REVIEW_IN_PROGRESS): {DENIED}", said)
        self.assertIn("cloudformation:ListStackResources", said, "the permission the read needs")
        self.assertIn("so setup did not wait for it, and it changed nothing in it", said)
        self.assert_ended_before_the_client(p)

    def test_b1012_a_preflight_ends_the_same_way_for_a_stack_that_holds_a_resource(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS", resources=LEFT_RESOURCE)
        p = self.run_full(*self.ARGS, "--preflight-only")
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertIn(f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", " ".join(p.stderr.split()))
        self.assert_ended_before_the_client(p)

    def test_b1012_the_local_route_ends_before_the_client_when_it_cannot_look_at_the_stack(self) -> None:
        # the local route looks at the state where the stack is read; a stack that names no bucket and whose state cannot be looked at is not removed on a guess
        self.local_tools()
        self.set_scenario(faults=[{"match": f"describe-stacks --stack-name {RUNNER} --query Stacks[0].StackStatus", "exit": 254, "stderr": THROTTLED}])
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.LOCAL)
        self.assertTrue(self.world().get("faults_seen", {}).get("0"), "TRIGGER PRESENT: the look at the state failed")
        self.assertEqual(p.returncode, 1, self.out(p))
        self.assertIn(f"could not look at the stack {RUNNER}: {THROTTLED}", " ".join(p.stderr.split()))
        said = self.said(p)
        self.assertNotIn("already deployed", said, "the run ends before it says a word about the stage and the client")
        self.assert_not_named_as_a_runner(said)
        self.assert_nothing_removed(reads=0)

    def test_b1012_status_and_doctor_name_a_stack_that_holds_a_resource_and_go_on(self) -> None:
        for command in (self.STATUS, self.DOCTOR):
            with self.subTest(command=command[0]):
                self.read_names_it(command, HOLDS.format(count=1, account=self.ACCOUNT, region=self.REGION), resources=LEFT_RESOURCE)

    def test_b1012_status_and_doctor_name_what_they_could_not_read_and_go_on(self) -> None:
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {RUNNER}", "exit": 254, "stderr": DENIED}])
        for command in (self.STATUS, self.DOCTOR):
            with self.subTest(command=command[0]):
                self.read_names_it(command, UNREAD.format(why=DENIED, account=self.ACCOUNT, region=self.REGION))


class UnchangedCase(DeployedBase):
    """A runner stack in every other state, and `--keep-runner`, keep what they had before this change."""

    COUNT_READ = ("cloudformation", "list-stack-resources", "--stack-name", RUNNER, "--query", "length(StackResourceSummaries)")

    def test_b1012_a_runner_that_an_earlier_setup_left_is_still_removed(self) -> None:
        self.seed_runner()
        p = self.run_full(*self.ARGS)
        said = self.said(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(STILL_INSTALLED, said, "the sentence before the run's own lines")
        self.assertIn(REMOVED_LATER, said)
        self.assertIn(f"Removing the runner stack {RUNNER} and its bucket {self.bucket} ...", said)
        self.assertIn("runner removed", said)
        self.assertFalse(self.runner_installed(), "the runner that was left is removed")
        self.assertEqual(len(self.later("cloudformation", "delete-stack", "--stack-name", RUNNER)), 1)
        self.assertEqual(self.later(*self.COUNT_READ), [], "only a stack in REVIEW_IN_PROGRESS has its resources counted")
        self.assertNotIn("REVIEW_IN_PROGRESS", said)

    def test_b1012_keep_runner_still_keeps_a_runner_that_was_left(self) -> None:
        self.seed_runner()
        p = self.run_full(*self.ARGS, "--keep-runner")
        said = self.said(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(STILL_INSTALLED, said)
        self.assertNotIn(REMOVED_LATER, said)
        self.assertNotIn("Removing the runner stack", said)
        self.assertTrue(self.runner_installed(), "--keep-runner keeps it")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [])
        self.assertEqual([c for c in self.later() if c[:2] in EMPTIES_A_BUCKET], [])
        self.assertEqual(self.later(*self.COUNT_READ), [])

    def test_b1012_a_bucket_that_cannot_be_emptied_is_still_retained_with_exit_8(self) -> None:
        self.seed_runner()
        self.set_scenario(faults=[{"match": f"list-object-versions --bucket {self.bucket}", "exit": 254,
                                   "stderr": "An error occurred (AccessDenied) when calling the ListObjectVersions operation: Access Denied"}])
        p = self.run_full(*self.ARGS)
        said = self.said(p)
        self.assertTrue(self.world().get("faults_seen", {}).get("0"), "TRIGGER PRESENT: the bucket's versions could not be listed")
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assertIn(REMOVED_LATER, said)
        self.assertIn(f"RETAINED stack {RUNNER} and bucket {self.bucket}: the bucket could not be emptied:", said)
        self.assertIn("setup is done, but the runner could not be removed (see RETAINED above for the cause)", said)
        self.assertTrue(self.runner_installed())
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "a runner whose bucket could not be emptied is not deleted")

    def test_b1012_keep_runner_with_the_stack_left_reads_nothing_and_ends_with_0(self) -> None:
        # nothing is removed with --keep-runner, so what the stack holds is not read: the run says what it said before, and ends with 0
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.ARGS, "--keep-runner")
        said = self.said(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("is not counted here as an installed runner", said)
        self.assertNotIn(STILL_INSTALLED, said)
        self.assertNotIn(REMOVED_LATER, said)
        self.assertNotIn("RETAINED", said)
        self.assert_nothing_removed(reads=0)

    def test_b1012_an_update_still_names_the_stack_before_the_confirmation_and_makes_it(self) -> None:
        # an update installs a runner, so it is the run that makes the stack that was left: the sentence before the confirmation stays, the stack is read
        # at the install, and the update removes its runner at its end. That is how a stack that a full setup on a deployed stage only names goes away.
        self.commit_more()
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.UPDATE)
        said = self.said(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("is not counted here as an installed runner", said)
        self.assertIn(INSTALLS_LATER, said)
        self.assertIn(f"The stack {RUNNER} is REVIEW_IN_PROGRESS and holds no resource: {MADE} (a deploy that was interrupted leaves a stack so). "
                      "CloudFormation is not changing it, so setup does not wait for it and makes the stack now", said)
        self.assertNotIn("It is not a runner", said)
        self.assertEqual(self.later("cloudformation", "list-stack-resources", "--stack-name", RUNNER), [READ])
        self.assertEqual(len(self.later("cloudformation", "deploy", "--stack-name", RUNNER)), 1, "the update's own deploy makes the stack")
        self.assertFalse(self.runner_installed(), "the update removed the runner it installed: no stack is left")

    def test_b1012_without_a_runner_stack_nothing_is_looked_at_or_read(self) -> None:
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        looks = [c for c in self.later("cloudformation", "describe-stacks", "--stack-name", RUNNER) if "Stacks[0].StackStatus" in c]
        self.assertEqual(looks, [], "no look at the state of a stack that is not there")
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [])
        self.assertNotIn("REVIEW_IN_PROGRESS", self.said(p))

    def test_b1012_status_and_doctor_keep_the_sentence_of_an_installed_runner_for_every_other_state(self) -> None:
        for status in ("CREATE_COMPLETE", "ROLLBACK_COMPLETE", "DELETE_FAILED"):
            for command in (self.STATUS, self.DOCTOR):
                with self.subTest(status=status, command=command[0]):
                    self.no_runner_stack()
                    if status == "CREATE_COMPLETE":
                        self.seed_runner()
                    else:
                        self.seed_stack(status=status)
                    self.mark = len(self.calls())
                    p = self.run_full(*command)
                    line = self.runner_line(p, command)
                    self.assertTrue(line.startswith(STILL_INSTALLED), line)
                    self.assertIn(AUTHORITY, line)
                    self.assertNotIn("REVIEW_IN_PROGRESS", self.said(p))
                    self.assertEqual(self.later("cloudformation", "list-stack-resources"), [], "only a stack in REVIEW_IN_PROGRESS has its resources read")

    def test_b1012_a_look_at_the_state_that_fails_keeps_the_sentence_of_an_installed_runner(self) -> None:
        # a read does not end on a look it could not make: without the state nothing shows that the stack was left so, and the line is the one of before
        self.set_scenario(faults=[{"match": f"describe-stacks --stack-name {RUNNER} --query Stacks[0].StackStatus", "exit": 254, "stderr": THROTTLED}])
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        for command in (self.STATUS, self.DOCTOR):
            with self.subTest(command=command[0]):
                self.mark = len(self.calls())
                p = self.run_full(*command)
                line = self.runner_line(p, command)
                self.assertTrue(line.startswith(STILL_INSTALLED), line)
                self.assert_nothing_removed(reads=0)


class WordsCase(HelperCase):
    """The runner's line of --status and --doctor at the level of the helper: which calls it costs for which stack, and an answer that is not one count."""

    LOOK = f"CALL cloudformation describe-stacks --stack-name {RUNNER} --query Stacks[0].StackStatus --output text"
    COUNT = f"CALL cloudformation list-stack-resources --stack-name {RUNNER} --query length(StackResourceSummaries) --output text"

    def words(self, state: str, answer: str = "", bucket: str = "", refused: str = "") -> tuple:
        p = self.sh(WORDS_SNIPPET, "lib", "runner", STATE=state, ANSWER=answer, BUCKET=bucket, REFUSED=refused, B1012_ACCOUNT=self.ACCOUNT,
                    B1012_REGION=self.REGION)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        lines = p.stdout.splitlines()
        return [c for c in lines if c.startswith("CALL ")], next(c[len("WORDS "):] for c in lines if c.startswith("WORDS "))

    def test_b1012_a_stack_that_names_its_bucket_is_a_runner_and_costs_no_call(self) -> None:
        calls, words = self.words("CREATE_COMPLETE", bucket=self.bucket)
        self.assertEqual(calls, [], "a stack that names its bucket was made from the runner's template: no look and no read")
        self.assertTrue(words.startswith(f"{STILL_INSTALLED} {self.ACCOUNT} (bucket {self.bucket})."), words)

    def test_b1012_a_stack_without_a_bucket_in_another_state_is_looked_at_once_and_not_read(self) -> None:
        for state in ("CREATE_IN_PROGRESS", "ROLLBACK_COMPLETE", "DELETE_FAILED", ""):
            with self.subTest(state=state):
                calls, words = self.words(state)
                self.assertEqual(calls, [self.LOOK])
                self.assertTrue(words.startswith(f"{STILL_INSTALLED} {self.ACCOUNT} (bucket none)."), words)

    def test_b1012_the_whole_answer_0_is_the_one_answer_read_as_empty(self) -> None:
        calls, words = self.words("REVIEW_IN_PROGRESS", "0")
        self.assertEqual(calls, [self.LOOK, self.COUNT])
        self.assertEqual(words, NOT_INSTALLED)

    def test_b1012_a_count_above_0_is_named_with_the_count(self) -> None:
        for count in ("1", "3", "100"):
            with self.subTest(count=count):
                calls, words = self.words("REVIEW_IN_PROGRESS", count)
                self.assertEqual(calls, [self.LOOK, self.COUNT])
                self.assertEqual(words, HOLDS.format(count=count, account=self.ACCOUNT, region=self.REGION))

    def test_b1012_a_read_that_is_refused_is_named_on_one_line(self) -> None:
        # the AWS CLI prints an empty line before its error text; the line of a read stays one line
        calls, words = self.words("REVIEW_IN_PROGRESS", refused="first line of the error\n" + DENIED)
        self.assertEqual(calls, [self.LOOK, self.COUNT])
        self.assertEqual(words, UNREAD.format(why="first line of the error " + DENIED, account=self.ACCOUNT, region=self.REGION))
        # a call that fails without a word of error is named too
        calls, words = self.words("REVIEW_IN_PROGRESS", refused="without a word")
        self.assertEqual(words, UNREAD.format(why="no answer", account=self.ACCOUNT, region=self.REGION))

    def test_b1012_an_answer_that_is_not_one_count_is_named_as_not_read(self) -> None:
        # a paged answer (one count a line), nothing, a word, a number that no count is written as, and more letters than the line shows
        for answer, shown in (("0\n3", "0 3"), ("", "nothing"), ("None", "None"), ("00", "00"), ("v" * 61, "v" * 60 + " ...")):
            with self.subTest(answer=answer):
                calls, words = self.words("REVIEW_IN_PROGRESS", answer)
                self.assertEqual(calls, [self.LOOK, self.COUNT])
                why = f"the count of its resources was asked for and the answer is not one number (the answer: {shown})"
                self.assertTrue(words.startswith(f"the stack {RUNNER} is REVIEW_IN_PROGRESS, and setup could not read what it holds: {why}. A stack in this "
                                                 "state normally holds nothing"), words)
                self.assertNotIn("holds no resource", words)
                self.assertNotIn("holds resources", words)
                self.assertNotIn("cloudformation:ListStackResources", words, "the read was answered: no permission is missing")
                self.assertIn(f"in the CloudFormation console (account {self.ACCOUNT}, Region {self.REGION})", words)


class EndsEarlyCase(DeployedBase):
    """An update installs a runner. One that ends before its own deploy of the runner stack says what a stack that was left in that state is."""

    LOCK_REFUSED = "An error occurred (AccessDeniedException) when calling the PutParameter operation: this identity may not write the parameter"
    LOCK_FAULT = {"match": "ssm put-parameter --name /hamh/direct/deploy-lock", "exit": 254, "stderr": LOCK_REFUSED}
    STAYS = f"The runner stack {RUNNER} stays installed"
    NO_RUNNER = f"The stack {RUNNER} was REVIEW_IN_PROGRESS when this run looked at it and holds no resource: no runner is installed."

    def ends_before_its_deploy(self, *faults: dict) -> str:
        """An update of a newer commit whose write of the deploy lock is refused: it ends with exit 5 before it installs its runner. Returns what it said."""
        self.commit_more()
        self.set_scenario(faults=[self.LOCK_FAULT, *faults])
        self.mark = len(self.calls())
        p = self.run_full(*self.UPDATE)
        said = self.said(p)
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertIn("could not take the deploy lock", said, "TRIGGER PRESENT: the run ended where it takes the lock, before it installs its runner")
        self.assertIn(self.LOCK_REFUSED, said)
        self.assertIn("The stage is unchanged: no build was started.", said)
        self.assertEqual(self.later("cloudformation", "deploy"), [], "TRIGGER PRESENT: no deploy of the runner stack")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "and nothing was removed")
        return said

    def test_b1012_an_update_that_ends_before_its_deploy_says_that_no_runner_is_installed(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        said = self.ends_before_its_deploy()
        self.assertEqual(said.count(self.NO_RUNNER), 1, said)
        self.assertNotIn(self.STAYS, said, "a stack in this state that holds nothing is no installed runner")
        self.assertIn(INSTALLS_LATER, said, "the sentence before the confirmation stays")
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [READ], "what the stack holds was read once, for that sentence")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "REVIEW_IN_PROGRESS", "the stack is as it was")

    def test_b1012_that_update_does_not_call_a_stack_that_holds_a_resource_empty(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS", resources=LEFT_RESOURCE)
        said = self.ends_before_its_deploy()
        self.assertIn(self.STAYS + ".", said, "the sentence it said before")
        self.assertNotIn(self.NO_RUNNER, said)
        self.assertNotIn("holds no resource", said)
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [READ])

    def test_b1012_that_update_does_not_call_a_stack_whose_resources_cannot_be_read_empty(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        said = self.ends_before_its_deploy({"match": f"list-stack-resources --stack-name {RUNNER}", "exit": 254, "stderr": DENIED})
        self.assertIn(self.STAYS + ".", said, "the sentence it said before")
        self.assertNotIn(self.NO_RUNNER, said)
        self.assertNotIn("holds no resource", said)
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [READ])

    def test_b1012_a_runner_that_was_left_still_stays_installed_when_that_update_ends_early(self) -> None:
        self.seed_runner()
        said = self.ends_before_its_deploy()
        self.assertIn(self.STAYS, said)
        self.assertNotIn("REVIEW_IN_PROGRESS", said)
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [], "only a stack that was left in REVIEW_IN_PROGRESS is read")

    def test_b1012_a_stack_without_a_bucket_in_another_state_keeps_its_sentence_and_is_not_read(self) -> None:
        # a runner stack whose first create rolled back names no bucket either: it was not left in REVIEW_IN_PROGRESS, so nothing is read and nothing new is said
        self.seed_stack(status="ROLLBACK_COMPLETE")
        said = self.ends_before_its_deploy()
        self.assertIn(self.STAYS + ".", said, "the sentence it said before")
        self.assertNotIn("REVIEW_IN_PROGRESS", said)
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [], "only a stack that was left in REVIEW_IN_PROGRESS is read")

    def test_b1012_without_a_runner_stack_that_update_says_that_no_runner_is_installed_and_reads_nothing(self) -> None:
        said = self.ends_before_its_deploy()
        self.assertIn("No runner is installed.", said)
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [])


class InstalledFirstCase(b999.ReviewBase):
    """A full setup installs its runner onto the stack that was left. When it ends after that install, its runner stays for the retry and the stack is not
    read a second time."""

    def test_b1012_a_full_setup_that_ends_after_its_install_says_that_its_runner_stays_and_reads_nothing_more(self) -> None:
        self.seed_stack(RUNNER, status="REVIEW_IN_PROGRESS")
        self.set_scenario(faults=[{"match": "s3api put-object --bucket", "exit": 254,
                                   "stderr": "An error occurred (AccessDenied) when calling the PutObject operation: Access Denied"}])
        p = self.run_setup_once()
        said = self.said(p)
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertIn("uploading the source archive", said, "TRIGGER PRESENT: the run ended at its upload, after it installed its runner")
        self.assertEqual(self.count_calls("cloudformation", "deploy", "--stack-name", RUNNER), 1, "TRIGGER PRESENT: its own deploy made the stack")
        self.assertIn(f"The runner stack {RUNNER} stays installed", said)
        self.assertNotIn("no runner is installed", said)
        self.assertEqual(self.resource_reads(RUNNER), 1, "the stack was read once, before the install, and not again for the last sentence")


class StaysCase(HelperCase):
    """The read of a run that installs no runner (`rn_runner_left_empty`) at the level of the helper: an answer that is not one count ends the run."""

    def stays(self, answer: str, known: str):
        return self.sh(STAYS_SNIPPET, "lib", "runner", ANSWER=answer, KNOWN=known, B1012_ACCOUNT=self.ACCOUNT, B1012_REGION=self.REGION)

    def test_b1012_an_answer_that_is_not_one_count_ends_the_run_that_installs_no_runner(self) -> None:
        # the answers of the run that installs a runner, each with the state known from the look and with the look made here
        for answer, shown in b999.ReadAnswerCase.NOT_A_COUNT:
            for known in ("REVIEW_IN_PROGRESS", ""):
                with self.subTest(answer=answer, known=known):
                    p = self.stays(answer, known)
                    self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
                    self.assertNotIn("RETURNED", p.stdout, "the function did not return: the run ended")
                    said = " ".join(p.stderr.split())
                    self.assertIn(f"could not read what the stack {RUNNER} holds (it is REVIEW_IN_PROGRESS): the count of its resources was asked for and "
                                  f"the answer is not one number (the answer: {shown})", said)
                    self.assertNotIn("is REVIEW_IN_PROGRESS and holds no resource", p.stdout + p.stderr)
                    self.assertNotIn("It is not a runner", p.stdout + p.stderr)
                    self.assertEqual(p.stdout.count(WordsCase.COUNT), 1, "what the stack holds was asked for once")

    def test_b1012_the_whole_answer_0_is_the_one_answer_for_which_that_read_returns(self) -> None:
        # the control of the test above: the same snippet returns 0 for the one answer that is read as empty
        for known in ("REVIEW_IN_PROGRESS", ""):
            with self.subTest(known=known):
                p = self.stays("0", known)
                self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
                self.assertIn("RETURNED 0", p.stdout)
                self.assertEqual(p.stdout.count(WordsCase.LOOK), 0 if known else 1, "a state that is known costs no look")


if __name__ == "__main__":
    unittest.main()
