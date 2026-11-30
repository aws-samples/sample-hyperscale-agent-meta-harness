"""A stack that an interrupted deploy left in REVIEW_IN_PROGRESS, driven without a terminal against the stand-in AWS CLI.

`aws cloudformation deploy` makes a change set and then executes it. A change set for a new stack makes the stack at once, in the state
REVIEW_IN_PROGRESS, without a template and without a resource, and the stack stays so until a change set of it is executed. A deploy that ends
between its two steps (Ctrl-C, a closed terminal, a lost connection) leaves such a stack: the CDK bootstrap stack `CDKToolkit` or the runner
stack `hamh-setup-runner`. Nothing changes it by itself. The AWS CLI's own deploy reads a stack in that state as one that does not exist and
makes a new change set for it; executing that one removes the change set that was left.

Before this change the next `./setup.sh` took the state for a stack that is being changed: it looked 120 times, 15 seconds apart (30 minutes),
and ended with exit 6 and "Something else is changing it". These cases pin what it does now:

- a stack in that state that holds no resource is read as a stack that does not exist yet: setup says what it found and goes on to its own
  deploy call, without a wait and without a delete (the runner stack in any account, the bootstrap stack in an account without a bootstrap);
- a stack in that state that holds a resource, or whose resources cannot be read, is not treated as empty: setup ends at once, says what it
  read and changes nothing;
- a stack that is really being changed is waited for as before, with the same lines.

The stand-in plays the state as CloudFormation documents it: a stack that a test seeds with the status alone stays in it at every look and
holds no resource, and the stand-in's `cloudformation deploy` makes a stack that is in this state, as the AWS CLI does (`StandInCase`). The
wait is short here as in every setup test: the pause between two looks is 0 seconds and `HAMH_SETUP_STACK_LOOKS` is 3.
"""

from __future__ import annotations

import unittest

import setup_fake_aws
from setup_full_support import FullBase
from test_setup_full_units import HelperCase

SETTLING = "(it is being changed); waiting for it to settle"
SOMETHING_ELSE = "Something else is changing it"
RUNNER = "hamh-setup-runner"
TOOLKIT = "CDKToolkit"
LEFT_RESOURCE = [{"logical": "LeftBucket", "type": "AWS::S3::Bucket", "id": "left-by-something-else"}]
DENIED = "An error occurred (AccessDenied) when calling the ListStackResources operation: this identity may not list the stack's resources"
# `rn_prepare_stack` with a stand-in for setup's call function: every call is printed, the look at the stack answers the state and the read of its
# resources answers ANSWER. The two lines after it stand for the deploy call that follows `rn_prepare_stack` in `rn_install` and in `rn_bootstrap`.
ANSWER_SNIPPET = r'''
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
ACCOUNT=$B999_ACCOUNT
REGION=$B999_REGION
rn_prepare_stack "$STACK"
aws_run cloudformation deploy --stack-name "$STACK"
printf 'WENT-ON-TO-THE-DEPLOY\n'
'''


class ReviewBase(FullBase):
    """A full setup with one stack seeded in a state; three looks at a stack that is being changed, no pause between them."""

    def seed_stack(self, name: str, **kw) -> None:
        w = self.open_world()
        w.w["stacks"][name] = {"outputs": {}, **kw}
        w.save()

    def run_setup_once(self):
        return self.run_full(*self.ARGS, HAMH_SETUP_STACK_LOOKS="3")

    @staticmethod
    def said(p) -> str:
        """Everything the run printed, as one line of single spaces."""
        return " ".join((p.stdout + p.stderr).split())

    def resource_reads(self, name: str) -> int:
        return self.count_calls("cloudformation", "list-stack-resources", "--stack-name", name)

    def assert_no_wait(self, p, name: str) -> None:
        said = self.said(p)
        self.assertNotIn(SETTLING, said, "setup must not wait for a stack that nothing is changing")
        self.assertNotIn(SOMETHING_ELSE, said, "nothing else is changing the stack")
        self.assertNotIn(f"the stack {name} is still", said)

    def assert_read_as_empty(self, p, name: str) -> None:
        said = self.said(p)
        self.assertIn(f"The stack {name} is REVIEW_IN_PROGRESS and holds no resource: a change set was made for it and has not been executed", said)
        # what becomes of a change set that was left is said: it can be one that a person made on purpose and still wants
        self.assertIn("when setup's change set is executed, CloudFormation removes the one that was left", said)

    def assert_nothing_made(self, name: str) -> None:
        self.assertEqual(self.count_calls("cloudformation", "deploy", "--stack-name", name), 0, "no deploy into a stack that was not read as empty")
        self.assertEqual(self.count_calls("cloudformation", "delete-stack", "--stack-name", name), 0, "setup deletes no stack in this state")
        # the bootstrap stack is looked at after the template build, which is one build of the runner; the build of the stage would be the next
        self.assertEqual(self.count_calls("codebuild", "start-build"), 1 if name == TOOLKIT else 0, "no build of the stage was started")


class LeftEmptyCase(ReviewBase):
    """The stack holds no resource: setup reads it as a stack that does not exist yet and makes it with its own deploy call."""

    def test_b999_a_runner_stack_left_in_review_without_a_resource_is_made_without_a_wait(self) -> None:
        # the runner stack's half: any full setup installs the runner, so the account's bootstrap is present here as in every full setup test
        self.seed_stack(RUNNER, status="REVIEW_IN_PROGRESS")
        p = self.run_setup_once()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_no_wait(p, RUNNER)
        self.assert_read_as_empty(p, RUNNER)
        self.assert_order(["cloudformation", "list-stack-resources", "--stack-name", RUNNER], ["cloudformation", "deploy", "--stack-name", RUNNER],
                          ["codebuild", "start-build"])
        self.assertEqual(self.count_calls("cloudformation", "delete-stack", "--stack-name", RUNNER), 1, "only the removal after the setup deletes it")

    def test_b999_a_bootstrap_stack_left_in_review_without_a_resource_is_made_without_a_wait(self) -> None:
        self.set_scenario(bootstrap_present=False)
        self.seed_stack(TOOLKIT, status="REVIEW_IN_PROGRESS")
        p = self.run_setup_once()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assert_no_wait(p, TOOLKIT)
        self.assert_read_as_empty(p, TOOLKIT)
        self.assert_order(["cloudformation", "list-stack-resources", "--stack-name", TOOLKIT], ["cloudformation", "deploy", "--stack-name", TOOLKIT],
                          ["codebuild", "start-build"])
        self.assertEqual(self.count_calls("cloudformation", "delete-stack", "--stack-name", TOOLKIT), 0, "setup never deletes the bootstrap stack here")
        self.assertEqual(self.world()["stacks"][TOOLKIT]["status"], "CREATE_COMPLETE")

    def test_b999_the_stack_is_read_once_and_not_looked_at_again(self) -> None:
        self.seed_stack(RUNNER, status="REVIEW_IN_PROGRESS")
        p = self.run_setup_once()
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.normalized_calls()
        deploy = next(n for n, c in enumerate(calls) if c[:4] == ["cloudformation", "deploy", "--stack-name", RUNNER])
        before = calls[:deploy]
        reads = [c for c in before if c[:2] == ["cloudformation", "list-stack-resources"]]
        self.assertEqual(reads, [["cloudformation", "list-stack-resources", "--stack-name", RUNNER, "--query", "length(StackResourceSummaries)", "--output", "text"]],
                         "one read of what the stack holds, with these arguments")
        looks = [c for c in before if c[:4] == ["cloudformation", "describe-stacks", "--stack-name", RUNNER] and "Stacks[0].StackStatus" in c]
        self.assertLessEqual(len(looks), 2, "one look before the confirmation at most and one at the install, never a row of looks:\n" + "\n".join(" ".join(c) for c in looks))


class NotEmptyCase(ReviewBase):
    """The stack holds a resource, or what it holds cannot be read: it is not treated as empty, and the run ends at once with what it read."""

    def assert_console_and_no_command(self, said: str) -> None:
        """The way out is the CloudFormation console of this run's account and Region. No command to type is printed: one without this run's profile
        would go to the default profile, which can be another account with a stack of the same name."""
        self.assertIn(f"in the CloudFormation console (account {self.ACCOUNT}, Region {self.REGION})", said)
        self.assertNotIn("aws cloudformation", said)

    def held(self, name: str) -> None:
        self.seed_stack(name, status="REVIEW_IN_PROGRESS", resources=LEFT_RESOURCE)
        p = self.run_setup_once()
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assert_no_wait(p, name)
        said = " ".join(p.stderr.split())
        self.assertIn(f"the stack {name} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", said)
        self.assertIn("so setup did not make the stack and changed nothing in it", said)
        # running setup again at once would meet the same stack: the line says when to run it again
        self.assertIn("--full again when the stack has settled or is deleted", said)
        self.assert_console_and_no_command(said)
        self.assertEqual(self.resource_reads(name), 1)
        self.assert_nothing_made(name)

    def unreadable(self, name: str) -> None:
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {name}", "exit": 254, "stderr": DENIED}])
        self.seed_stack(name, status="REVIEW_IN_PROGRESS")
        p = self.run_setup_once()
        self.assertEqual(p.returncode, 1, self.out(p))
        self.assert_no_wait(p, name)
        said = " ".join(p.stderr.split())
        self.assertIn(f"could not read what the stack {name} holds", said)
        self.assertIn("REVIEW_IN_PROGRESS", said)
        self.assertIn("ListStackResources", said, "the AWS text is passed on")
        self.assertIn("cloudformation:ListStackResources", said, "the permission the read needs")
        self.assertIn("if it holds no resource and no one still needs its change set, delete it there", said,
                      "the way out when the read stays refused; a stack of the bootstrap's name can be another project's")
        self.assert_console_and_no_command(said)
        self.assert_nothing_made(name)

    def test_b999_a_runner_stack_in_review_that_holds_a_resource_is_not_treated_as_empty(self) -> None:
        self.held(RUNNER)

    def test_b999_a_bootstrap_stack_in_review_that_holds_a_resource_is_not_treated_as_empty(self) -> None:
        self.set_scenario(bootstrap_present=False)
        self.held(TOOLKIT)

    def test_b999_a_runner_stack_in_review_whose_resources_cannot_be_read_ends_the_run_at_once(self) -> None:
        self.unreadable(RUNNER)

    def test_b999_a_bootstrap_stack_in_review_whose_resources_cannot_be_read_ends_the_run_at_once(self) -> None:
        self.set_scenario(bootstrap_present=False)
        self.unreadable(TOOLKIT)


class StillChangingCase(ReviewBase):
    """A stack that is really being changed is waited for as before: the same lines, the same exit, and no read of its resources."""

    def changing(self, name: str, status: str) -> None:
        self.seed_stack(name, status=status, polls_left=1000, then="CREATE_COMPLETE")
        p = self.run_setup_once()
        self.assertEqual(p.returncode, 6, self.out(p))
        self.assertIn(f"The stack {name} is {status} {SETTLING}", self.said(p))
        said = " ".join(p.stderr.split())
        self.assertIn(f"the stack {name} is still {status}", said)
        self.assertIn(f"{SOMETHING_ELSE}. Run ./setup.sh again when it has finished.", said)
        self.assertEqual(self.resource_reads(name), 0, "only a stack in REVIEW_IN_PROGRESS has its resources read")
        self.assert_nothing_made(name)

    def test_b999_a_runner_stack_that_is_being_changed_is_still_waited_for(self) -> None:
        self.changing(RUNNER, "UPDATE_ROLLBACK_IN_PROGRESS")

    def test_b999_a_bootstrap_stack_that_is_being_made_is_still_waited_for(self) -> None:
        self.set_scenario(bootstrap_present=False)
        self.changing(TOOLKIT, "CREATE_IN_PROGRESS")


class BeforeTheConfirmationCase(ReviewBase):
    """What setup says about the runner stack before the confirmation. A runner that is installed is named on every run with what anyone who may start
    its builds can do. A runner stack in REVIEW_IN_PROGRESS has installed no runner, so that sentence is not said of it: the run names the state, and
    what the stack holds is read where the runner is installed, not before the confirmation."""

    STILL_INSTALLED = f"the runner stack {RUNNER} is still installed in account"
    AUTHORITY = "runs commands with the authority of the CDK roles through it"
    LEFT = ("the runner stack {name} in account {account} is REVIEW_IN_PROGRESS: a change set was made for it and has not been executed (a deploy that was "
            "interrupted leaves a stack so). A stack in this state normally holds nothing, so it is not counted here as an installed runner. Before setup "
            "installs the runner, it reads what the stack holds.")

    def left(self) -> str:
        return self.LEFT.format(name=RUNNER, account=self.ACCOUNT)

    def test_b999_a_runner_stack_left_in_review_is_not_named_as_an_installed_runner_before_the_confirmation(self) -> None:
        self.seed_stack(RUNNER, status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.ARGS, "--preflight-only")
        self.assertEqual(p.returncode, 0, self.out(p))
        said = self.said(p)
        self.assertNotIn(self.STILL_INSTALLED, said, "no runner is installed by a stack in this state")
        self.assertNotIn(self.AUTHORITY, said, "a stack in this state has no CodeBuild project that anyone could start")
        self.assertIn(self.left(), said)
        self.assertEqual(self.resource_reads(RUNNER), 0, "what the stack holds is read at the install, not before the confirmation")
        self.assertEqual(self.mutations(), [])

    def test_b999_a_full_run_says_it_first_and_reads_the_stack_at_the_install(self) -> None:
        self.seed_stack(RUNNER, status="REVIEW_IN_PROGRESS")
        p = self.run_setup_once()
        self.assertEqual(p.returncode, 0, self.out(p))
        said = self.said(p)
        self.assertNotIn(self.STILL_INSTALLED, said)
        self.assertNotIn(self.AUTHORITY, said)
        self.assertLess(said.index(self.left()), said.index(f"The stack {RUNNER} is REVIEW_IN_PROGRESS and holds no resource:"),
                        "the state is named before the confirmation, and the stack is read as empty at the install")
        self.assertEqual(self.resource_reads(RUNNER), 1)

    def test_b999_a_runner_stack_in_any_other_state_is_still_named_as_an_installed_runner(self) -> None:
        # the standing sentence stays for every other state: only REVIEW_IN_PROGRESS is the state of a stack that was never made
        for status, more in (("CREATE_COMPLETE", {}), ("ROLLBACK_COMPLETE", {}), ("UPDATE_ROLLBACK_IN_PROGRESS", {"polls_left": 1000, "then": "UPDATE_ROLLBACK_COMPLETE"})):
            with self.subTest(status=status):
                self.seed_stack(RUNNER, status=status, **more)
                p = self.run_full(*self.ARGS, "--preflight-only")
                said = self.said(p)
                self.assertIn(self.STILL_INSTALLED, said, self.out(p))
                self.assertIn(self.AUTHORITY, said)
                self.assertNotIn("is not counted here as an installed runner", said)


class ReadAnswerCase(HelperCase):
    """The answer of the one read, at the level of the helper, because the stand-in account answers one page. The AWS CLI prints one count for each page
    of a paged answer, so an answer of more than one line is not the count 0, whatever its first line says: only the whole answer `0` is read as empty."""

    READ = "CALL cloudformation list-stack-resources --stack-name {name} --query length(StackResourceSummaries) --output text"

    def answer(self, text: str, name: str = RUNNER):
        return self.sh(ANSWER_SNIPPET, "lib", "runner", STACK=name, ANSWER=text, B999_ACCOUNT=self.ACCOUNT, B999_REGION=self.REGION)

    def assert_ended_in_the_read(self, p, name: str = RUNNER) -> None:
        lines = p.stdout.splitlines()
        self.assertNotIn("WENT-ON-TO-THE-DEPLOY", lines, "the run must end in the read:\n" + p.stdout + p.stderr)
        self.assertEqual([c for c in lines if c.startswith("CALL cloudformation deploy")], [], "no deploy into a stack that was not read as empty")
        self.assertEqual([c for c in lines if c.startswith("CALL cloudformation delete-stack")], [], "setup deletes no stack in this state")
        self.assertEqual([c for c in lines if "list-stack-resources" in c], [self.READ.format(name=name)], "one read, with these arguments")
        self.assertNotIn("is REVIEW_IN_PROGRESS and holds no resource", p.stdout + p.stderr, "the line of a stack that was read as empty")

    def test_b999_the_answer_0_on_one_line_is_read_as_empty_and_the_deploy_follows(self) -> None:
        # the real service's answer for a stack in this state: the one line 0, exit 0
        for name in (RUNNER, TOOLKIT):
            with self.subTest(stack=name):
                p = self.answer("0", name)
                self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
                lines = p.stdout.splitlines()
                self.assertEqual([c for c in lines if "list-stack-resources" in c], [self.READ.format(name=name)])
                self.assertTrue(any(c.startswith(f"The stack {name} is REVIEW_IN_PROGRESS and holds no resource: ") for c in lines), p.stdout)
                self.assertEqual(lines[-2:], [f"CALL cloudformation deploy --stack-name {name}", "WENT-ON-TO-THE-DEPLOY"])

    def test_b999_an_answer_of_two_lines_whose_first_is_0_is_not_read_as_empty(self) -> None:
        # a paged answer: no resource on the first page and three on the second
        for name in (RUNNER, TOOLKIT):
            with self.subTest(stack=name):
                p = self.answer("0\n3", name)
                self.assertIn(p.returncode, (1, 5), p.stdout + p.stderr)
                self.assert_ended_in_the_read(p, name)

    # answers that are not one count, each with the words the run shows for it: nothing, a word, a paged answer (one count a line), a number that
    # no count is written as, 60 letters (shown whole), 61 letters (the first that is shown cut) and 70 letters (shown cut). The pair of 60 and 61
    # letters holds the limit from both sides: a limit of 59 cuts the 60 letters, and a limit of 61 shows the 61 letters whole.
    NOT_A_COUNT = (("", "nothing"), ("None", "None"), ("abc", "abc"), ("0\n3", "0 3"), ("0\n0", "0 0"), ("100\n37", "100 37"), ("00", "00"),
                   ("-1", "-1"), ("1.5", "1.5"), ("0 3", "0 3"), ("y" * 60, "y" * 60), ("w" * 61, "w" * 60 + " ..."), ("x" * 70, "x" * 60 + " ..."))

    def test_b999_an_answer_that_is_not_one_count_ends_as_could_not_read(self) -> None:
        for text, shown in self.NOT_A_COUNT:
            with self.subTest(answer=text):
                p = self.answer(text)
                self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
                said = " ".join(p.stderr.split())
                self.assertIn(f"could not read what the stack {RUNNER} holds (it is REVIEW_IN_PROGRESS): the count of its resources was asked for and the "
                              f"answer is not one number (the answer: {shown})", said)
                self.assertIn(f"(the answer: {shown})\n", p.stderr, "the answer is shown on one line, at the end of the message's own line")
                self.assertNotIn("holds resources", said, "a sentence about resources is not true of an answer that is no count")
                self.assertNotIn("counted:", said)
                self.assertIn("so setup did not wait for it, and it changed nothing in it", said)
                self.assertIn(f"in the CloudFormation console (account {self.ACCOUNT}, Region {self.REGION})", said)
                self.assertIn("if it holds no resource and no one still needs its change set, delete it there", said)
                self.assertNotIn("aws cloudformation", said, "no command to type")
                self.assertNotIn("cloudformation:ListStackResources", said, "the read was answered: no permission is missing")
                self.assert_ended_in_the_read(p)

    def test_b999_a_count_above_0_ends_as_holds_resources(self) -> None:
        for text in ("1", "3", "100"):
            with self.subTest(answer=text):
                p = self.answer(text)
                self.assertEqual(p.returncode, 5, p.stdout + p.stderr)
                said = " ".join(p.stderr.split())
                self.assertIn(f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: {text})", said)
                self.assertNotIn("could not read", said)
                self.assert_ended_in_the_read(p)


class StandInCase(unittest.TestCase):
    """What the stand-in AWS CLI needs for these cases: the count of a list in a query, as the AWS CLI's JMESPath gives it."""

    def test_b999_the_stand_in_counts_a_list_with_length(self) -> None:
        self.assertEqual(setup_fake_aws.jmespath("length(StackResourceSummaries)", {"StackResourceSummaries": []}), 0)
        self.assertEqual(setup_fake_aws.jmespath("length(StackResourceSummaries)", {"StackResourceSummaries": [{"LogicalResourceId": "a"}, {"LogicalResourceId": "b"}]}), 2)
        self.assertEqual(setup_fake_aws.as_text(0), "0\n")

    def test_b999_the_stand_in_refuses_the_count_of_what_is_no_list(self) -> None:
        # JMESPath's length() takes a string, an array or an object; for a field that is missing the AWS CLI ends with an error and prints no count
        with self.assertRaises(setup_fake_aws.AwsError):
            setup_fake_aws.jmespath("length(StackResourceSummaries)", {})


if __name__ == "__main__":
    unittest.main()
