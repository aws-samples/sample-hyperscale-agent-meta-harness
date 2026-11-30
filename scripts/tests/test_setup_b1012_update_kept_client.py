"""`./setup.sh --update` that installs the client an earlier update downloaded and checked, with the runner stack left in
REVIEW_IN_PROGRESS, driven without a terminal against the stand-in AWS CLI.

An update of the commit the stage already runs needs only the client. When an earlier update of that commit downloaded and checked one and ended
before it installed it, the next update installs that copy: no runner is installed and no build runs (`full_update_reuse_check` and
`full_reuse_flow` of scripts/setup/full.sh), and a runner that an earlier setup left goes once the client is in place.

A deploy of the runner stack `hamh-setup-runner` that ended between its two steps leaves the stack in REVIEW_IN_PROGRESS, without a template, a
resource or an output. Before this change such an update took that stack for a runner that an earlier setup left: it said that setup reads the
stack before it installs the runner (it installed none and read nothing), tried to empty a bucket that the stack does not have, printed RETAINED
and ended with exit 8.

These cases pin what that update does now, which is what a full setup on a deployed stage does
(test_setup_b1012_runner_stack_left_deployed.py):

- a stack in that state that holds no resource is no runner. The update reads it once, before its plan and its question, names it by its state
  in one sentence, says nothing of a removal, empties no bucket, deletes no stack and ends with 0; a dry run and a preflight say the same
  sentence (`KeptClientLeftEmptyCase`);
- a stack in that state that holds a resource, or whose resources cannot be read, is never treated as empty: the update ends at once with exit 5
  or exit 1 and the sentences of the run that installs a runner, before its question, with the receipt as it was (`KeptClientNotEmptyCase`);
- everything else keeps what it had: without the stack the kept client is installed, a runner that an earlier setup left is removed,
  `--keep-runner` keeps it, an update that has a kept client but deploys (`--force-deploy`) installs a runner and says the sentence about the
  stack before its plan, an update on a stage that is being changed says the sentence before it ends, and a full setup that keeps the runner
  says its sentence where it said it (`KeptClientUnchangedCase`); an update without a kept client says the sentence once (`NoKeptClientCase`).
"""

from __future__ import annotations

import unittest

from setup_full_support import is_mutating
from test_setup_b1012_runner_stack_left_deployed import (DENIED, EMPTIES_A_BUCKET, INSTALLS_LATER, LEFT_EMPTY, LEFT_RESOURCE, MADE, READ, REMOVED_LATER,
                                                         RUNNER, STILL_INSTALLED)
from test_setup_update_guard import UpdateBase
from test_setup_update_integration import IntBase
from test_setup_update_runner import NOW, RunnerUpdateBase

NOT_COUNTED = "is not counted here as an installed runner"
USED_AGAIN = "is used again: no runner and no build are needed"
DRY = ("--update", "--profile", "work", "--region", "us-east-1", "--dry-run")
PREFLIGHT = ("--update", "--profile", "work", "--region", "us-east-1", "--preflight-only")


class KeptClientBase(IntBase):
    """A deployed stage, then an update that downloaded and checked its client and ended before it installed it, then the stage's record says
    that it runs that commit: the next update of the same commit installs the kept client with no runner and no build."""

    def setUp(self) -> None:
        super().setUp()
        self.set_scenario(nine_stacks=True)
        self.deployed()
        head = self.commit_more()
        # the client is downloaded and checked, then `ham models` fails here, so the new client is not installed
        p = self.run_full(*self.UPDATE, FAKE_MODELS_RC="1")
        self.assertNotEqual(p.returncode, 0, self.out(p))
        self.assertTrue((self.receipt_dir() / "download" / "verified" / "SHA256SUMS").is_file(), "TRIGGER PRESENT: the checked client is kept in the receipt folder")
        cfg = self.deploy_starts()[-1]["SETUP_CONFIG_SHA256"]
        RunnerUpdateBase.seed_record(self, status="deployed", commit=head, tree="f" * 64, accounts=cfg, updated=NOW)
        self.assertFalse(self.runner_installed(), "TRIGGER PRESENT: the update that ended early removed its runner")
        self.starts = len(self.deploy_starts())
        self.mark = len(self.calls())

    def seed_stack(self, **kw) -> None:
        w = self.open_world()
        w.w["stacks"][RUNNER] = {"outputs": {}, **kw}
        w.save()
        self.mark = len(self.calls())

    def seed_runner(self) -> None:
        w = self.open_world()
        w.make_runner()
        w.save()
        self.mark = len(self.calls())

    @staticmethod
    def words(p) -> str:
        """Everything the run printed, as one line of single spaces."""
        return " ".join((p.stdout + p.stderr).split())

    def later(self, *words: str) -> list:
        """The calls since the mark that begin with `words`."""
        return [c for c in self.normalized_calls()[self.mark:] if c[: len(words)] == list(words)]

    def assert_the_kept_client_route(self, said: str) -> None:
        self.assertEqual(len(self.deploy_starts()), self.starts, "TRIGGER PRESENT: no build ran")
        self.assertIn(USED_AGAIN, said, "TRIGGER PRESENT: this run installs the kept client, so it installs no runner")
        self.assertEqual(self.later("cloudformation", "deploy", "--stack-name", RUNNER), [], "TRIGGER PRESENT: this run deploys no runner")

    def assert_not_taken_for_a_runner(self, said: str) -> None:
        self.assertNotIn(STILL_INSTALLED, said, "no runner is installed by a stack in this state")
        self.assertNotIn("bucket none", said, "a stack in this state has no bucket")
        self.assertNotIn(REMOVED_LATER, said)
        self.assertNotIn("Removing the runner stack", said, "nothing of a stack in this state is removed")
        self.assertNotIn("RETAINED", said)
        self.assertNotIn("the runner could not be removed", said)
        self.assertNotIn(INSTALLS_LATER, said, "this run installs no runner, so it does not say what setup does before it installs one")

    def assert_the_stack_is_as_it_was(self, reads: int = 1) -> None:
        """The record of calls since the mark: no delete-stack call, no call that empties a bucket, no deploy of the runner stack and no other
        change in the account; what the stack holds was read `reads` times, with the arguments of the one read; the stack is as it was."""
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "no delete-stack call")
        self.assertEqual([c for c in self.later() if c[:2] in EMPTIES_A_BUCKET], [], "no call that empties a bucket")
        self.assertEqual(self.later("cloudformation", "deploy"), [], "no deploy")
        self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "the run changed nothing in the account")
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [READ] * reads, "the reads of what the stack holds")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "REVIEW_IN_PROGRESS", "the stack is as it was")


class KeptClientLeftEmptyCase(KeptClientBase):
    """The stack holds no resource: it is no runner. The update that installs the kept client names it once and removes nothing."""

    def test_b1012_an_update_that_installs_the_kept_client_names_the_stack_once_and_ends_with_0(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(LEFT_EMPTY), 1, "one sentence names the stack:\n" + self.out(p))
        self.assertNotIn(NOT_COUNTED, said, "the stack is named once, by the sentence of the read")
        self.assert_not_taken_for_a_runner(said)
        self.assert_the_stack_is_as_it_was()
        self.assertEqual(self.receipt().get("state"), "installed", "the kept client is installed")
        self.assertEqual(self.receipt().get("retained", ""), "", "nothing is listed as RETAINED")
        # the sentence is said where the route is known: after the sentence about the kept client and before the plan
        self.assertLess(said.index(USED_AGAIN), said.index(LEFT_EMPTY))
        self.assertLess(said.index(LEFT_EMPTY), said.index("no runner is installed"), "before the plan's lines:\n" + self.out(p))

    def test_b1012_two_such_updates_in_a_row_end_the_same_way(self) -> None:
        # the first run installs the kept client, so the second one builds the client with a runner of its own: its deploy makes the stack
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.mark = len(self.calls())
        q = self.run_full(*self.UPDATE)
        said = self.words(q)
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertEqual(said.count(INSTALLS_LATER), 1, "this run installs a runner")
        # the receipt says installed by now, so this run has no kept client: it says the sentence where it said it, before the lines that follow
        self.assertLess(said.index(INSTALLS_LATER), said.index("This update builds only the client"), self.out(q))
        self.assertEqual(len(self.later("cloudformation", "deploy", "--stack-name", RUNNER)), 1, "its own deploy makes the stack")
        self.assertFalse(self.runner_installed(), "and it removed the runner it installed: no stack is left")

    def test_b1012_a_dry_run_and_a_preflight_of_that_update_say_the_same_sentence(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        before = self.receipt_path().read_bytes()
        for command in (DRY, PREFLIGHT):
            with self.subTest(command=command[-1]):
                self.mark = len(self.calls())
                p = self.run_full(*command)
                said = self.words(p)
                self.assert_the_kept_client_route(said)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertEqual(said.count(LEFT_EMPTY), 1, self.out(p))
                self.assertNotIn(NOT_COUNTED, said)
                self.assert_not_taken_for_a_runner(said)
                self.assert_the_stack_is_as_it_was()
                self.assertEqual(self.receipt_path().read_bytes(), before, "a dry run and a preflight write nothing")


class KeptClientNotEmptyCase(KeptClientBase):
    """A stack in that state that holds a resource, or whose resources cannot be read, is never treated as empty: the update ends at once."""

    def assert_ended_before_anything_was_written(self, p, before: bytes) -> None:
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertNotIn(LEFT_EMPTY, said, "a stack that was not read as empty is not called empty")
        self.assertNotIn("is REVIEW_IN_PROGRESS and holds no resource", said)
        self.assert_not_taken_for_a_runner(said)
        self.assertNotIn("Log of this run:", said, "the run ended before it made its log and wrote its receipt")
        self.assertNotIn("the copy downloaded and checked earlier for this commit, sha256", said, "the kept client was not installed")
        self.assertEqual(self.receipt_path().read_bytes(), before, "the receipt is as it was")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "no delete-stack call")
        self.assertEqual([c for c in self.later() if c[:2] in EMPTIES_A_BUCKET], [], "no call that empties a bucket")
        self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "the run changed nothing in the account")
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [READ], "what the stack holds was read once")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "REVIEW_IN_PROGRESS", "the stack is as it was")

    def test_b1012_that_update_ends_at_once_for_a_stack_that_holds_a_resource(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS", resources=LEFT_RESOURCE)
        before = self.receipt_path().read_bytes()
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 5, self.out(p))
        said = " ".join(p.stderr.split())
        self.assertIn(f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", said)
        self.assertIn("so setup did not make the stack and changed nothing in it", said)
        self.assertIn("--update again when the stack has settled or is deleted", said)
        self.assert_ended_before_anything_was_written(p, before)

    def test_b1012_that_update_ends_at_once_for_a_stack_whose_resources_cannot_be_read(self) -> None:
        self.set_scenario(faults=[{"match": f"list-stack-resources --stack-name {RUNNER}", "exit": 254, "stderr": DENIED}])
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        before = self.receipt_path().read_bytes()
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 1, self.out(p))
        said = " ".join(p.stderr.split())
        self.assertIn(f"could not read what the stack {RUNNER} holds (it is REVIEW_IN_PROGRESS): {DENIED}", said)
        self.assertIn("cloudformation:ListStackResources", said, "the permission the read needs")
        self.assertIn("so setup did not wait for it, and it changed nothing in it", said)
        self.assert_ended_before_anything_was_written(p, before)

    def test_b1012_a_dry_run_of_that_update_ends_the_same_way_for_a_stack_that_holds_a_resource(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS", resources=LEFT_RESOURCE)
        before = self.receipt_path().read_bytes()
        p = self.run_full(*DRY)
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertIn(f"the stack {RUNNER} is REVIEW_IN_PROGRESS and holds resources (counted: 1)", " ".join(p.stderr.split()))
        self.assert_ended_before_anything_was_written(p, before)


class KeptClientUnchangedCase(KeptClientBase):
    """Without the stack, with a runner that an earlier setup left, with `--keep-runner`, and for an update that deploys: what the update did before."""

    def test_b1012_without_the_stack_the_kept_client_is_installed_and_nothing_is_read(self) -> None:
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn("REVIEW_IN_PROGRESS", said)
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [], "only a stack in REVIEW_IN_PROGRESS has its resources counted")
        self.assertEqual([c for c in self.calls()[self.mark:] if is_mutating(c)], [], "an update that installs the kept client changes nothing in the account")
        self.assertEqual(self.receipt().get("state"), "installed")

    def test_b1012_a_runner_that_an_earlier_setup_left_is_still_removed_by_that_update(self) -> None:
        self.seed_runner()
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(STILL_INSTALLED), 1, "the sentence before the run's own lines, once:\n" + self.out(p))
        self.assertIn(f"Removing the runner stack {RUNNER} and its bucket {self.bucket} ...", said)
        self.assertIn("runner removed", said)
        self.assertFalse(self.runner_installed(), "the runner that was left is removed")
        self.assertEqual(len(self.later("cloudformation", "delete-stack", "--stack-name", RUNNER)), 1)
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [], "only a stack in REVIEW_IN_PROGRESS has its resources counted")
        self.assertNotIn("REVIEW_IN_PROGRESS", said)

    def test_b1012_keep_runner_still_keeps_a_runner_that_was_left_on_that_update(self) -> None:
        self.seed_runner()
        p = self.run_full(*self.UPDATE, "--keep-runner")
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(STILL_INSTALLED), 1, self.out(p))
        self.assertNotIn("Removing the runner stack", said)
        self.assertTrue(self.runner_installed(), "--keep-runner keeps it")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [])
        self.assertEqual([c for c in self.later() if c[:2] in EMPTIES_A_BUCKET], [])
        self.assertEqual(self.later("cloudformation", "list-stack-resources"), [])

    def test_b1012_keep_runner_with_the_stack_left_reads_nothing_on_that_update_and_ends_with_0(self) -> None:
        # nothing is removed with --keep-runner, so what the stack holds is not read: the run names the stack by its state, as a run that
        # keeps a runner did before, without the sentence about a runner that this run does not install
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.UPDATE, "--keep-runner")
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(NOT_COUNTED), 1, self.out(p))
        self.assertIn(f"the runner stack {RUNNER} in account {self.ACCOUNT} is REVIEW_IN_PROGRESS: {MADE}", said)
        self.assertNotIn(LEFT_EMPTY, said, "what the stack holds was not read")
        self.assert_not_taken_for_a_runner(said)
        self.assert_the_stack_is_as_it_was(reads=0)

    def test_b1012_an_update_with_a_kept_client_that_deploys_still_says_the_sentence_and_makes_the_stack(self) -> None:
        # --force-deploy builds and deploys, so the kept client is not installed alone: this update installs a runner. The sentence about the
        # stack is said once the run knows that, before its plan, and the stack is read where the runner is installed.
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.UPDATE, "--force-deploy")
        said = self.words(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn(USED_AGAIN, said, "TRIGGER PRESENT: the kept client is not installed alone")
        self.assertEqual(len(self.deploy_starts()), self.starts + 1, "TRIGGER PRESENT: a build ran")
        self.assertEqual(said.count(NOT_COUNTED), 1, self.out(p))
        self.assertEqual(said.count(INSTALLS_LATER), 1, self.out(p))
        self.assertLess(said.index(INSTALLS_LATER), said.index("== What setup will do"), "before the plan")
        self.assertIn(f"The stack {RUNNER} is REVIEW_IN_PROGRESS and holds no resource: {MADE} (a deploy that was interrupted leaves a stack so). "
                      "CloudFormation is not changing it, so setup does not wait for it and makes the stack now", said)
        self.assertNotIn("It is not a runner", said)
        self.assertEqual(self.later("cloudformation", "list-stack-resources", "--stack-name", RUNNER), [READ])
        self.assertEqual(len(self.later("cloudformation", "deploy", "--stack-name", RUNNER)), 1, "the update's own deploy makes the stack")
        self.assertFalse(self.runner_installed(), "the update removed the runner it installed: no stack is left")

    def test_b1012_an_update_whose_kept_client_no_longer_matches_builds_it_and_says_the_sentence_before_its_plan(self) -> None:
        # the kept copy no longer hashes to its line, so it is not installed: this update builds the client with a runner of its own
        with (self.receipt_dir() / "download" / "verified" / "ham").open("ab") as f:
            f.write(b"x")
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn(USED_AGAIN, said, "TRIGGER PRESENT: the kept client is not installed")
        self.assertEqual(len(self.deploy_starts()), self.starts + 1, "TRIGGER PRESENT: a build ran")
        self.assertEqual(said.count(NOT_COUNTED), 1, self.out(p))
        self.assertEqual(said.count(INSTALLS_LATER), 1, self.out(p))
        self.assertLess(said.index(INSTALLS_LATER), said.index("== What setup will do"), "before the plan")
        self.assertEqual(len(self.later("cloudformation", "deploy", "--stack-name", RUNNER)), 1, "the update's own deploy makes the stack")
        self.assertFalse(self.runner_installed(), "the update removed the runner it installed: no stack is left")

    def test_b1012_an_update_with_a_kept_client_on_a_stage_that_is_being_changed_still_names_the_stack_before_it_ends(self) -> None:
        # only on a deployed stage can an update install the client it kept: this one ends before that is decided, and says what it said
        w = self.open_world()
        w.w["stacks"]["hamh-direct-control"]["status"] = "UPDATE_IN_PROGRESS"
        w.save()
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("is being changed right now: hamh-direct-control UPDATE_IN_PROGRESS", said, "TRIGGER PRESENT: the run ended before it knew its route")
        self.assertEqual(said.count(NOT_COUNTED), 1, self.out(p))
        self.assertLess(said.index(NOT_COUNTED), said.index("is being changed right now"), "before the line that ends the run")
        self.assert_the_stack_is_as_it_was(reads=0)

    def test_b1012_a_full_setup_that_keeps_the_runner_on_that_stage_still_names_the_stack_before_its_own_lines(self) -> None:
        # only an update can install the client it kept: a full setup with --keep-runner says what it said, where it said it
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.ARGS, "--keep-runner")
        said = self.words(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(NOT_COUNTED), 1, self.out(p))
        self.assertLess(said.index(NOT_COUNTED), said.index("== The stage is already deployed"))
        self.assert_the_stack_is_as_it_was(reads=0)


class NoKeptClientCase(UpdateBase):
    """An update that has no kept client installs a runner: it says the sentence about the stack once, before its plan, as before."""

    def test_b1012_an_update_without_a_kept_client_says_the_sentence_once_before_its_plan(self) -> None:
        self.deployed()
        self.commit_more()
        w = self.open_world()
        w.w["stacks"][RUNNER] = {"outputs": {}, "status": "REVIEW_IN_PROGRESS"}
        w.save()
        p = self.run_full(*self.UPDATE)
        said = " ".join((p.stdout + p.stderr).split())
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(NOT_COUNTED), 1, self.out(p))
        self.assertEqual(said.count(INSTALLS_LATER), 1, self.out(p))
        self.assertLess(said.index(INSTALLS_LATER), said.index("== What setup will do"), "before the plan")


if __name__ == "__main__":
    unittest.main()
