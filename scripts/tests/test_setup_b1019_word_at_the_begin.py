#!/usr/bin/env python3
"""The receipt's word `retained` at the begin of a run that passes its confirmation.

A run that passes its confirmation (a full setup that builds, an update that builds, the update that installs the client it kept) used to clear
the word when it began (full_state_begin of scripts/setup/full.sh), with no look at the account. The update that installs the kept client
installs no runner and removes nothing, so beside a runner stack that can still hold resources, or beside the bucket the word names, the word
went while the stack and the bucket stood, and `./setup.sh --status` then ended with 0 and named nothing.

What holds now: a word that names the runner's stack, or the stack and a bucket, is not cleared at the begin. The last step of every full
setup and update about the runner (full_runner_word) judges it: by the state of the stack, and by one look at the bucket the word names. A run
that ends before that step (a build that fails) leaves the word as it was. A runner that the run built with and keeps on purpose
(--keep-runner) is installed, not left behind, so a word about its stack and its own bucket goes. A word of another kind (a teardown's word
about the stage's network resources) is cleared at the begin as before.

Every test reads the receipt, the stand-in account and the stand-in's record of calls. No real account is called.
"""

from __future__ import annotations

import unittest

import test_setup_b1012_update_kept_client as kept
import test_setup_b1018_runner_stack_no_bucket as b1018
import test_setup_b1019_receipt_retained as b1019
from setup_full_support import normalize
from test_setup_update_guard import UpdateBase

RUNNER = b1019.RUNNER
OTHER = "some-other-bucket-of-the-word"
WHERE = ("--profile", "work", "--region", "us-east-1")
BUILD_FAILS = {"final": "FAILED", "result": "fail", "failed_phase": "deploy", "detail": "DEPLOY-FAIL stack hamh-direct-network"}


class BeginMixin(b1019.WordMixin):
    """The stand-in account around the runner's name, and what a run left of the word."""

    def held(self) -> list:
        return [{"logical": "SetupBucket", "type": "AWS::S3::Bucket", "id": self.bucket},
                {"logical": "RunnerRole", "type": "AWS::IAM::Role", "id": "hamh-setup-runner-role"}]

    def stack_put(self, state: str, tags: dict | None = None) -> None:
        """A runner stack that names no bucket in `state`; one that is not rolled back still holds the bucket and the role."""
        w = self.open_world()
        doc = {"outputs": {}, "status": state, "tags": dict(b1018.TAGS if tags is None else tags)}
        if state != "ROLLBACK_COMPLETE":
            doc["resources"] = self.held()
        w.w["stacks"][RUNNER] = doc
        w.save()

    def bucket_put(self, name: str) -> None:
        w = self.open_world()
        w.w.setdefault("buckets", {})[name] = True
        w.put(name, "left/by-an-earlier-setup", b"left")
        w.save()
        self.assertTrue(self.open_world().bucket_exists(name), "TRIGGER PRESENT: the bucket the word names exists")

    def bucket_there(self, name: str) -> bool:
        return self.open_world().bucket_exists(name)

    def stack_state(self) -> str:
        return self.world().get("stacks", {}).get(RUNNER, {}).get("status", "gone")

    def since(self, mark: int, *words: str) -> list:
        return [n for n in (normalize(c) for c in self.calls()[mark:]) if n[: len(words)] == list(words)]

    def looks(self, mark: int, bucket: str) -> int:
        """The looks at one bucket (s3api head-bucket) that the calls after `mark` hold."""
        return len([n for n in self.since(mark, "s3api", "head-bucket") if bucket in n])

    def word(self) -> str:
        return self.receipt().get("retained", "")

    def assert_status_names_it(self, word: str) -> str:
        code, out = self.status_lines()
        self.assertEqual(code, 8, "status ends with exit 8 while the word stands:\n" + out)
        self.assertIn(f"RETAINED {word}", out)
        return out

    def assert_status_is_clean(self) -> None:
        code, out = self.status_lines()
        self.assertNotIn("RETAINED", out, "status prints no RETAINED line:\n" + out)
        self.assertEqual(code, 0, out)


class KeptClientBeginCase(BeginMixin, kept.KeptClientBase):
    """The update that installs the client it kept installs no runner and removes nothing: it does not clear the runner's word on its way."""

    def kept_update(self):
        mark = len(self.calls())
        p = self.run_full(*self.UPDATE)
        self.assert_the_kept_client_route(self.words(p))
        return p, mark

    def beside_a_stack(self, state: str) -> None:
        word = f"stack {RUNNER} and bucket {self.bucket}"
        self.stack_put(state)
        self.bucket_put(self.bucket)
        self.write_word(word)
        p, mark = self.kept_update()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.word(), word, "the stack and the bucket stand, so the word stays")
        self.assertEqual(self.stack_state(), state, "TRIGGER PRESENT: the stack stands")
        self.assertTrue(self.bucket_there(self.bucket), "TRIGGER PRESENT: the bucket stands")
        self.assertEqual(self.since(mark, "cloudformation", "delete-stack"), [], "nothing is deleted")
        self.assertEqual(self.looks(mark, self.bucket), 0, "a stack that can hold resources decides: no look at the bucket is needed")
        self.assert_status_names_it(word)

    def test_b1019_that_update_keeps_the_word_beside_a_failed_create_that_can_hold_resources(self) -> None:
        self.beside_a_stack("CREATE_FAILED")

    def test_b1019_that_update_keeps_the_word_beside_a_failed_rollback_that_can_hold_resources(self) -> None:
        self.beside_a_stack("ROLLBACK_FAILED")

    def bucket_stands(self, bucket: str) -> None:
        word = f"stack {RUNNER} and bucket {bucket}"
        self.bucket_put(bucket)
        self.write_word(word)
        p, mark = self.kept_update()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.stack_state(), "gone", "TRIGGER PRESENT: no runner stack stands")
        self.assertEqual(self.word(), word, "the bucket stands, so the word stays")
        self.assertTrue(self.bucket_there(bucket))
        self.assertEqual(self.looks(mark, bucket), 1, "one look at the bucket the word names")
        self.assertIn(b1019.KEPT_FOR_BUCKET.format(bucket=bucket, account=self.ACCOUNT, again="./setup.sh --update"), self.words(p))
        self.assert_status_names_it(word)

    def test_b1019_that_update_keeps_the_word_while_the_runners_bucket_stands(self) -> None:
        self.bucket_stands(self.bucket)

    def test_b1019_that_update_keeps_the_word_while_another_bucket_it_names_stands(self) -> None:
        self.bucket_stands(OTHER)

    def test_b1019_that_update_keeps_the_word_beside_a_rolled_back_stack_that_is_not_setups(self) -> None:
        word = f"stack {RUNNER} and bucket {self.bucket}"
        self.stack_put("ROLLBACK_COMPLETE", tags={})
        self.bucket_put(self.bucket)
        self.write_word(word)
        p, mark = self.kept_update()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.stack_state(), "ROLLBACK_COMPLETE", "TRIGGER PRESENT: a stack without setup's tags is not deleted")
        self.assertEqual(self.word(), word, "the bucket stands, so the word stays")
        self.assertEqual(self.looks(mark, self.bucket), 1, "one look at the bucket the word names")
        self.assert_status_names_it(word)

    def nothing_stands(self, word: str, looks: int) -> None:
        self.assertEqual(self.stack_state(), "gone", "TRIGGER PRESENT: no runner stack stands")
        self.assertFalse(self.bucket_there(self.bucket), "TRIGGER PRESENT: the bucket is gone")
        self.write_word(word)
        p, mark = self.kept_update()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.word(), "", "nothing of the runner stands, so the word goes at the end of the run")
        self.assertEqual(self.looks(mark, self.bucket), looks, "a word that names a bucket costs one look, a word that names the stack none")
        self.assert_status_is_clean()

    def test_b1019_that_update_clears_a_word_that_names_a_bucket_at_its_end_when_nothing_stands(self) -> None:
        self.nothing_stands(f"stack {RUNNER} and bucket {self.bucket}", 1)

    def test_b1019_that_update_clears_a_word_that_names_the_stack_at_its_end_when_nothing_stands(self) -> None:
        self.nothing_stands(f"stack {RUNNER}", 0)


class UpdateBuildsBeginCase(BeginMixin, UpdateBase):
    """An update that builds installs a runner, builds and removes the runner: the word is judged at its end, after that removal."""

    def setUp(self) -> None:
        super().setUp()
        self.deployed()
        self.commit_more()

    def build(self, *more: str):
        mark = len(self.calls())
        p = self.run_full(*self.UPDATE, *more)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(len(self.since(mark, "codebuild", "start-build")), 1, "TRIGGER PRESENT: this update ran a build")
        return p, mark

    def looks_after_the_removal(self, mark: int, bucket: str) -> int:
        """The looks at one bucket that come after the delete of the runner stack: the look of the word's judge at the end of the run."""
        calls = [normalize(c) for c in self.calls()[mark:]]
        gone = [i for i, n in enumerate(calls) if n[:2] == ["cloudformation", "delete-stack"] and RUNNER in n]
        self.assertTrue(gone, "TRIGGER PRESENT: the update deleted its runner stack")
        return len([n for n in calls[gone[-1] + 1:] if n[:2] == ["s3api", "head-bucket"] and bucket in n])

    def test_b1019_an_update_that_builds_keeps_a_word_that_names_another_bucket_that_stands(self) -> None:
        word = f"stack {RUNNER} and bucket {OTHER}"
        self.bucket_put(OTHER)
        self.write_word(word)
        p, mark = self.build()
        self.assertFalse(self.runner_installed(), "TRIGGER PRESENT: the update removed its runner")
        self.assertEqual(self.word(), word, "the bucket the word names stands, so the word stays")
        self.assertTrue(self.bucket_there(OTHER))
        self.assertEqual(self.looks(mark, OTHER), 1, "one look at the bucket the word names")
        self.assertIn(b1019.KEPT_FOR_BUCKET.format(bucket=OTHER, account=self.ACCOUNT, again="./setup.sh --update"), " ".join((p.stdout + p.stderr).split()))
        self.assert_status_names_it(word)

    def nothing_stands(self, word: str, looks: int) -> None:
        self.write_word(word)
        p, mark = self.build()
        self.assertFalse(self.runner_installed(), "TRIGGER PRESENT: the update removed its runner")
        self.assertFalse(self.bucket_there(self.bucket), "TRIGGER PRESENT: the runner's bucket went with the runner")
        self.assertEqual(self.word(), "", "nothing of the runner stands, so the word goes at the end of the run")
        self.assertEqual(self.looks_after_the_removal(mark, self.bucket), looks,
                         "a word that names a bucket costs one look at it after the removal, a word that names the stack none")
        self.assert_status_is_clean()

    def test_b1019_an_update_that_builds_clears_a_word_that_names_the_runners_bucket_at_its_end(self) -> None:
        self.nothing_stands(f"stack {RUNNER} and bucket {self.bucket}", 1)

    def test_b1019_an_update_that_builds_clears_a_word_that_names_the_stack_at_its_end(self) -> None:
        self.nothing_stands(f"stack {RUNNER}", 0)

    def test_b1019_a_runner_that_the_update_keeps_on_purpose_is_no_leftover(self) -> None:
        word = f"stack {RUNNER} and bucket {self.bucket}"
        self.write_word(word)
        p, mark = self.build("--keep-runner")
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: the runner is kept")
        self.assertTrue(self.bucket_there(self.bucket), "TRIGGER PRESENT: its bucket is kept")
        self.assertEqual(self.word(), "", "the runner this run built with and keeps is installed, not left behind")
        self.assert_status_is_clean()

    def test_b1019_a_kept_runner_does_not_clear_a_word_about_another_bucket(self) -> None:
        word = f"stack {RUNNER} and bucket {OTHER}"
        self.bucket_put(OTHER)
        self.write_word(word)
        p, mark = self.build("--keep-runner")
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: the runner is kept")
        self.assertEqual(self.word(), word, "the other bucket stands, so the word stays")
        self.assertEqual(self.looks(mark, OTHER), 1, "one look at the bucket the word names")
        self.assert_status_names_it(word)

    def test_b1019_a_word_of_a_teardown_is_cleared_at_the_begin_as_before(self) -> None:
        self.write_word(b1019.NETWORK_WORD)
        self.set_scenario(build=dict(BUILD_FAILS))
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertEqual(self.word(), "", "a word that is not the runner's is cleared when the run begins, also by a run that fails later")


class MiddleCase(BeginMixin, UpdateBase):
    """A run that passes its confirmation and fails before its end leaves the runner's word as it was, and status names it."""

    def update_fails(self, word: str) -> None:
        self.deployed()
        self.commit_more()
        self.write_word(word)
        self.set_scenario(build=dict(BUILD_FAILS))
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 5, "TRIGGER PRESENT: the build failed after the confirmation\n" + self.out(p))
        self.assertEqual(self.receipt().get("state"), "failed", "TRIGGER PRESENT: the run passed its confirmation and wrote the receipt")
        self.assertEqual(self.word(), word, "the run ended before its last step about the runner, so the word stands as before the run")
        out = self.assert_status_names_it(word)
        self.assertRegex(out, r"(?m)^STATUS stage=direct state=deployed ")

    def test_b1019_an_update_that_fails_in_the_middle_leaves_a_word_that_names_a_bucket_as_it_was(self) -> None:
        self.update_fails(f"stack {RUNNER} and bucket {OTHER}")

    def test_b1019_an_update_that_fails_in_the_middle_leaves_a_word_that_names_the_stack_as_it_was(self) -> None:
        self.update_fails(f"stack {RUNNER}")

    def test_b1019_a_full_setup_that_fails_in_the_middle_leaves_the_word_as_it_was(self) -> None:
        word = f"stack {RUNNER} and bucket {OTHER}"
        self.set_scenario(build=dict(BUILD_FAILS))
        first = self.run_full(*self.ARGS)
        self.assertEqual(first.returncode, 5, "TRIGGER PRESENT: a first full setup failed and left a receipt\n" + self.out(first))
        self.write_word(word)
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 5, "TRIGGER PRESENT: the build failed after the confirmation\n" + self.out(p))
        self.assertEqual(self.word(), word, "the run ended before its last step about the runner, so the word stands as before the run")
        out = self.assert_status_names_it(word)
        self.assertRegex(out, r"(?m)^STATUS stage=direct state=failed ")


if __name__ == "__main__":
    unittest.main()
