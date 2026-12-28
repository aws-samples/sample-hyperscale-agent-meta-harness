"""The receipt's word `retained` says what is true of the runner now, driven without a terminal against the stand-in AWS CLI.

A full setup that cannot remove the runner an earlier setup left prints RETAINED, ends with exit 8 and writes the word into the receipt
(`retained`: "stack hamh-setup-runner and bucket <name>"). `./setup.sh --status` prints that word as its RETAINED line and ends with exit 8.
Before this change only a run that builds, or a teardown that left nothing, cleared the word. `./setup.sh --full` on a deployed stage builds
nothing, so after it had removed the runner (exit 0, "runner removed") the receipt still held the word, and status went on printing
"RETAINED stack hamh-setup-runner and bucket ..." with exit 8 beside "runner:   not installed".

What these cases pin:

- a run that ends with no runner retained leaves a receipt without the word: it removed the runner, or no runner stack stands, or the stack is
  no runner (REVIEW_IN_PROGRESS without a resource, or ROLLBACK_COMPLETE without a bucket). Status then ends as on a stage without a leftover
  (`ClearedCase`);
- a stack that names no bucket clears the word only in ROLLBACK_COMPLETE, the one state of which CloudFormation says that what the create made
  is deleted. In every other state the stack can still hold what an earlier removal left (a failed delete keeps the bucket it could not empty),
  so the word is left as it stands and status ends as before (`NoBucketCase`; `BareWordCase` at the level of the helper);
- a word that names a bucket is not cleared on "no runner stack stands" alone: the run makes ONE read of the bucket the word names, the read
  the removal uses. While that bucket exists, or while it cannot be looked at, the word stays for the bucket, the run says so in one sentence
  and status ends as before. A word that names only the stack costs no read (`BucketWordCase`; `NoReceiptCase` at the level of the helper);
- a run that retains a runner again writes the word again; a runner that stays on purpose (`--keep-runner`) leaves the word; a word that a
  teardown wrote about the stage's network resources is not the runner's and stays (`StaysCase`);
- an update keeps clearing the word when it begins, as before (`KeptClientUpdateCase`).

`NoReceiptCase` runs the one place that clears the word (`full_runner_word`) at the level of the helper: a run without a receipt, and each of
its conditions alone.
"""

from __future__ import annotations

import json
import unittest

import test_setup_b1012_runner_stack_left_deployed as b1012
import test_setup_b1012_update_kept_client as kept
import test_setup_b1018_runner_stack_no_bucket as b1018
from setup_full_support import normalize
from test_setup_full_units import HelperCase

RUNNER = b1012.RUNNER
REFUSED = "An error occurred (AccessDenied) when calling the ListObjectVersions operation: Access Denied"
NETWORK_WORD = "vpc-0abc1234 (VPC with its subnets and security groups; AgentCore holds 1 network interface(s) in it)"
THROTTLED_LOOK = "An error occurred (Throttling) when calling the HeadBucket operation: Rate exceeded"
# what aws_run of lib.sh adds to the text of a throttle (issue 1525)
SLOW = "; the AWS service s3api asked to slow down (too many requests at once); wait a minute, then try again"
# what a run says when it leaves a word that names a bucket: the bucket exists, or it could not be looked at
KEPT_FOR_BUCKET = ("the bucket {bucket} of a runner that an earlier setup could not remove still exists, so the receipt keeps listing it as RETAINED "
                   "and ./setup.sh --status ends with exit 8. Empty and delete the bucket in the S3 console (account {account}), then run {again} "
                   "again: that run clears the word.")
UNREAD_BUCKET = ("setup could not look at the bucket {bucket} of a runner that an earlier setup could not remove ({why}), so the receipt keeps "
                 "listing it as RETAINED and ./setup.sh --status ends with exit 8. Run {again} again once the look works.")


class WordMixin:
    def write_word(self, word: str) -> None:
        """The receipt as a machine holds it that met a RETAINED end before: the word is written into the file a setup left."""
        path = self.receipt_path()
        doc = json.loads(path.read_text())
        doc["retained"] = word
        path.write_text(json.dumps(doc, indent=2) + "\n")
        self.assertEqual(self.receipt().get("retained"), word, "TRIGGER PRESENT: the receipt holds the word")

    def status_lines(self) -> tuple:
        p = self.run_full("--status", "--profile", "work", "--region", "us-east-1")
        return p.returncode, p.stdout


class RetainedBase(WordMixin, b1012.DeployedBase):
    def retained_first(self) -> str:
        """A full setup on the deployed stage that ends RETAINED: the bucket of the runner an earlier setup left cannot be emptied."""
        self.seed_runner()
        self.set_scenario(faults=[{"match": f"list-object-versions --bucket {self.bucket}", "exit": 254, "stderr": REFUSED}])
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 8, self.out(p))
        word = f"stack {RUNNER} and bucket {self.bucket}"
        self.assertEqual(self.receipt().get("retained"), word, "TRIGGER PRESENT: the receipt lists the runner as RETAINED")
        code, out = self.status_lines()
        self.assertEqual(code, 8, "TRIGGER PRESENT: status ends with exit 8\n" + out)
        self.assertIn(f"RETAINED {word}", out, "TRIGGER PRESENT: status prints the word")
        return word

    def assert_status_as_without_a_leftover(self, control: tuple) -> None:
        code, out = self.status_lines()
        self.assertNotIn("RETAINED", out, "status prints no RETAINED line:\n" + out)
        self.assertEqual(code, control[0], "status ends as it does on a stage without a leftover:\n" + out)
        self.assertIn("  runner:   not installed", out)

    def bucket_gone(self) -> None:
        """The bucket the word names is gone too: a person emptied and deleted it."""
        w = self.open_world()
        w.w["buckets"].pop(self.bucket, None)
        w.w["versions"].pop(self.bucket, None)
        w.save()
        self.assertFalse(self.open_world().bucket_exists(self.bucket), "TRIGGER PRESENT: the bucket is gone")

    def bucket_reads(self, mark: int) -> list:
        """The looks at the bucket the word names that the calls after `mark` hold."""
        return [n for n in (normalize(c) for c in self.calls()[mark:]) if n[:2] == ["s3api", "head-bucket"] and self.bucket in n]


class ClearedCase(RetainedBase):
    """A run that ends with no runner retained leaves a receipt without the word."""

    def test_b1019_a_run_that_removes_the_runner_clears_the_word_and_status_ends_as_without_a_leftover(self) -> None:
        control = self.status_lines()
        self.assertNotIn("RETAINED", control[1], "TRIGGER PRESENT: the control is a stage without a leftover")
        self.retained_first()
        self.set_scenario(faults=[])
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("runner removed", self.said(p), "TRIGGER PRESENT: this run removed the runner")
        self.assertFalse(self.runner_installed())
        self.assertEqual(self.receipt().get("retained", ""), "", "the receipt no longer lists the runner as RETAINED")
        self.assert_status_as_without_a_leftover(control)

    def test_b1019_the_local_route_clears_the_word_too(self) -> None:
        control = self.status_lines()
        self.retained_first()
        self.set_scenario(faults=[])
        self.local_tools()
        p = self.run_full(*self.LOCAL)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("runner removed", self.said(p), "TRIGGER PRESENT: this run removed the runner")
        self.assertEqual(self.receipt().get("retained", ""), "")
        self.assert_status_as_without_a_leftover(control)

    def test_b1019_a_run_that_finds_no_runner_stack_clears_the_word(self) -> None:
        # the stack went by another way (a person deleted it): the next full setup has nothing to remove
        control = self.status_lines()
        self.retained_first()
        self.set_scenario(faults=[])
        self.no_runner_stack()
        self.bucket_gone()
        mark = len(self.calls())
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn("runner removed", self.said(p), "TRIGGER PRESENT: this run removed nothing")
        self.assertEqual(len(self.bucket_reads(mark)), 1, "one read says that the bucket the word names is gone")
        self.assertEqual(self.receipt().get("retained", ""), "")
        self.assert_status_as_without_a_leftover(control)

    def test_b1019_a_stack_that_is_no_runner_clears_a_word_of_an_earlier_release(self) -> None:
        # a machine that met the exit 8 or before their fixes holds the word without a bucket. The two states in which the stack
        # holds nothing clear it: REVIEW_IN_PROGRESS after a read that counted no resource, and ROLLBACK_COMPLETE
        for state in ("REVIEW_IN_PROGRESS", "ROLLBACK_COMPLETE"):
            with self.subTest(state=state):
                self.write_word(f"stack {RUNNER}")
                self.seed_stack(status=state)
                p = self.run_full(*self.ARGS)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertEqual(self.receipt().get("retained", ""), "", "the stack is no runner, so no runner is retained")
                code, out = self.status_lines()
                self.assertNotIn("RETAINED", out)


class NoBucketCase(RetainedBase):
    """A stack that names no bucket and the word: only ROLLBACK_COMPLETE clears it. In every other state the stack can still hold resources."""

    def held(self) -> list:
        return [{"logical": "SetupBucket", "type": "AWS::S3::Bucket", "id": self.bucket},
                {"logical": "RunnerRole", "type": "AWS::IAM::Role", "id": "hamh-setup-runner-role"}]

    def assert_the_word_stays(self, state: str, word: str) -> None:
        """The stack stands in `state` without an output and holds resources; the full setup names it and leaves the word; status ends as before."""
        self.seed_stack(status=state, tags=dict(b1018.TAGS), resources=self.held())
        before = self.status_lines()
        self.assertIn(f"RETAINED {word}", before[1], "TRIGGER PRESENT: status prints the word before the run")
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.said(p).count(f"The stack {RUNNER} is {state} and names no bucket: "), 1,
                         "TRIGGER PRESENT: the run read the stack as one that names no bucket\n" + self.out(p))
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], state, "TRIGGER PRESENT: the stack stands")
        self.assertEqual(self.receipt().get("retained"), word, "the word is left as it stands")
        code, out = self.status_lines()
        self.assertEqual(code, before[0], "status ends as before:\n" + out)
        self.assertIn(f"RETAINED {word}", out)

    def test_b1019_a_removal_that_left_the_stack_holding_its_bucket_keeps_the_word(self) -> None:
        # an earlier run could not empty the bucket; the stack then stands without an output and still holds that bucket and the role
        for state in ("DELETE_FAILED", "CREATE_FAILED"):
            with self.subTest(state=state):
                word = self.retained_first()
                self.set_scenario(faults=[])
                self.assert_the_word_stays(state, word)
                self.assertIn(self.bucket, self.world()["buckets"], "TRIGGER PRESENT: the bucket that could not be emptied still exists")

    def test_b1019_a_word_that_names_the_stack_stays_in_every_state_but_rollback_complete(self) -> None:
        for state in ("DELETE_FAILED", "CREATE_FAILED", "ROLLBACK_FAILED", "CREATE_COMPLETE", "CREATE_IN_PROGRESS", "DELETE_IN_PROGRESS"):
            with self.subTest(state=state):
                self.write_word(f"stack {RUNNER}")
                self.assert_the_word_stays(state, f"stack {RUNNER}")

    def test_b1019_a_rolled_back_stack_clears_the_word_with_and_without_setups_tag(self) -> None:
        for label, tags, stands in (("without the tag", {}, True), ("with the tag", dict(b1018.TAGS), False)):
            with self.subTest(stack=label):
                self.write_word(f"stack {RUNNER}")
                self.seed_stack(status="ROLLBACK_COMPLETE", tags=tags)
                p = self.run_full(*self.ARGS)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertEqual(RUNNER in self.world()["stacks"], stands, "TRIGGER PRESENT: named and left without the tag, deleted with it\n" + self.out(p))
                self.assertEqual(self.receipt().get("retained", ""), "", "CloudFormation deleted what the create had made, so nothing is retained in it")
                code, out = self.status_lines()
                self.assertNotIn("RETAINED", out)
                self.assertNotEqual(code, 8, out)


class BucketWordCase(RetainedBase):
    """A word that names a bucket: "no runner stack stands" alone does not clear it. One read says whether the bucket the word names exists."""

    def assert_the_word_stays_for_the_bucket(self, args: tuple, word: str, again: str = "./setup.sh --full") -> None:
        self.assertTrue(self.open_world().bucket_exists(self.bucket), "TRIGGER PRESENT: the bucket the word names exists")
        mark = len(self.calls())
        p = self.run_full(*args)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn("runner removed", self.said(p), "TRIGGER PRESENT: this run removed nothing")
        self.assertEqual(len(self.bucket_reads(mark)), 1, "ONE read of the bucket the word names\n" + self.out(p))
        self.assertEqual(self.receipt().get("retained"), word, "the bucket exists, so the word stays for it")
        self.assertEqual(self.said(p).count(KEPT_FOR_BUCKET.format(bucket=self.bucket, account=self.ACCOUNT, again=again)), 1,
                         "one sentence says why the word stays:\n" + self.out(p))
        self.assertTrue(self.open_world().bucket_exists(self.bucket), "the run changed nothing of the bucket")
        code, out = self.status_lines()
        self.assertEqual(code, 8, "status ends as before:\n" + out)
        self.assertIn(f"RETAINED {word}", out)

    def test_b1019_the_word_stays_while_the_bucket_it_names_exists(self) -> None:
        # the way out of a delete that failed on the bucket: a person deleted the stack and kept the bucket
        control = self.status_lines()
        word = self.retained_first()
        self.set_scenario(faults=[])
        self.no_runner_stack()
        self.assert_the_word_stays_for_the_bucket(self.ARGS, word)
        # once the bucket is gone the next run clears the word
        self.bucket_gone()
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.receipt().get("retained", ""), "")
        self.assert_status_as_without_a_leftover(control)

    def test_b1019_the_local_route_keeps_the_word_for_the_bucket_too(self) -> None:
        word = self.retained_first()
        self.set_scenario(faults=[])
        self.no_runner_stack()
        self.local_tools()
        self.assert_the_word_stays_for_the_bucket(self.LOCAL, word, again="./setup.sh --full --build-on local")

    def test_b1019_a_rolled_back_stack_does_not_clear_a_word_whose_bucket_exists(self) -> None:
        # the stack was deleted and a later create of it rolled back: it holds nothing, and the bucket of the earlier runner still exists
        word = self.retained_first()
        self.set_scenario(faults=[])
        self.seed_stack(status="ROLLBACK_COMPLETE")
        self.assert_the_word_stays_for_the_bucket(self.ARGS, word)
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "ROLLBACK_COMPLETE", "the stack without the tag is named and left")

    def test_b1019_a_bucket_that_cannot_be_looked_at_keeps_the_word(self) -> None:
        word = self.retained_first()
        self.no_runner_stack()
        self.bucket_gone()
        self.set_scenario(faults=[{"match": f"head-bucket --bucket {self.bucket}", "exit": 254, "stderr": THROTTLED_LOOK}])
        mark = len(self.calls())
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(len(self.bucket_reads(mark)), 1, "TRIGGER PRESENT: the look was made and failed\n" + self.out(p))
        self.assertEqual(self.receipt().get("retained"), word, "a look that fails never says that the bucket is gone")
        self.assertEqual(self.said(p).count(UNREAD_BUCKET.format(bucket=self.bucket, why=THROTTLED_LOOK + SLOW, again="./setup.sh --full")), 1, self.out(p))
        code, out = self.status_lines()
        self.assertEqual(code, 8, out)

    def test_b1019_a_word_that_names_only_the_stack_costs_no_read_of_a_bucket(self) -> None:
        self.write_word(f"stack {RUNNER}")
        mark = len(self.calls())
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.bucket_reads(mark), [], "no bucket is named, so none is read")
        self.assertEqual(self.receipt().get("retained", ""), "")


class StaysCase(RetainedBase):
    """The word stays where it is still true, and where it is not the runner's."""

    def test_b1019_a_run_that_retains_again_writes_the_word_again(self) -> None:
        word = self.retained_first()
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assertIn(f"RETAINED stack {RUNNER} and bucket {self.bucket}:", self.said(p))
        self.assertEqual(self.receipt().get("retained"), word)
        code, out = self.status_lines()
        self.assertEqual(code, 8, out)
        self.assertIn(f"RETAINED {word}", out)

    def test_b1019_keep_runner_leaves_the_word_of_a_runner_that_stands(self) -> None:
        word = self.retained_first()
        self.set_scenario(faults=[])
        p = self.run_full(*self.ARGS, "--keep-runner")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: the runner stands")
        self.assertEqual(self.receipt().get("retained"), word, "a runner still stands, so the word is not cleared")

    def test_b1019_a_refused_delete_of_a_rolled_back_stack_writes_the_word_and_keeps_one_that_names_a_bucket(self) -> None:
        refused = "An error occurred (AccessDenied) when calling the DeleteStack operation: this identity may not delete the stack"
        named = f"stack {RUNNER} and bucket {self.bucket}"
        self.seed_stack(status="ROLLBACK_COMPLETE", tags=dict(b1018.TAGS))
        self.set_scenario(faults=[{"match": f"cloudformation delete-stack --stack-name {RUNNER}", "exit": 254, "stderr": refused}])
        for label, before, after in (("no word", "", f"stack {RUNNER}"), ("a word that names a bucket too", named, named)):
            with self.subTest(receipt=label):
                if before:
                    self.write_word(before)
                p = self.run_full(*self.ARGS)
                self.assertEqual(p.returncode, 8, self.out(p))
                self.assertIn(f"RETAINED stack {RUNNER}: the stack could not be deleted: {refused}", self.said(p), "TRIGGER PRESENT: the delete was refused")
                self.assertEqual(self.receipt().get("retained"), after)
                code, out = self.status_lines()
                self.assertEqual(code, 8, out)
                self.assertIn(f"RETAINED {after}", out)

    def test_b1019_a_word_of_a_teardown_about_the_network_is_not_the_runners_and_stays(self) -> None:
        self.write_word(NETWORK_WORD)
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.receipt().get("retained"), NETWORK_WORD, "a full setup on a deployed stage does not read the stage's network resources")


class KeptClientUpdateCase(WordMixin, kept.KeptClientBase):
    """The update that installs the client it kept passes its confirmation. A word that names the runner's stack is not cleared when that run
    begins: the last step of the run judges it, by one look at the bucket the word names (test_setup_b1019_word_at_the_begin holds the cases
    in which the word stays). A word of a teardown is cleared at the begin as before."""

    def test_b1019_that_update_clears_the_runners_word_at_its_end_by_one_look_at_the_bucket(self) -> None:
        self.write_word(f"stack {RUNNER} and bucket {self.bucket}")
        self.assertFalse(self.open_world().bucket_exists(self.bucket), "TRIGGER PRESENT: the bucket the word names is gone")
        mark = len(self.calls())
        p = self.run_full(*self.UPDATE)
        said = self.words(p)
        self.assert_the_kept_client_route(said)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.receipt().get("retained", ""), "")
        looks = [n for n in (normalize(c) for c in self.calls()[mark:]) if n[:2] == ["s3api", "head-bucket"] and self.bucket in n]
        self.assertEqual(len(looks), 1, "the word goes by the look at the end of the run, not when the run begins")

    def test_b1019_that_update_still_clears_a_word_of_a_teardown_at_its_begin(self) -> None:
        self.write_word(NETWORK_WORD)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.receipt().get("retained", ""), "", "as before: the begin of a run that passed its confirmation clears the word")


NO_RUNNER_SNIPPET = b1018.STUB + r"""
if rn_runner_bare; then printf 'RETURNED 0 act=%s no_runner=%s\n' "$RN_BARE_ACT" "$RN_NO_RUNNER"; else printf 'RETURNED %s act=%s no_runner=%s\n' "$?" "$RN_BARE_ACT" "$RN_NO_RUNNER"; fi
"""


class BareWordCase(HelperCase):
    """`rn_runner_bare` at the level of the helper: which read makes the stack no runner for the receipt's word (`RN_NO_RUNNER`)."""

    def bare(self, known: str, tags: str = b1018.OWN_TAGS, tagfail: str = "", exists: str = "1", bucket: str = "", keep: str = "0") -> str:
        p = self.sh(NO_RUNNER_SNIPPET, "lib", "runner", KNOWN=known, STATE=known, TAGSOUT=tags, TAGFAIL=tagfail, LOOKFAIL="", EXISTS=exists, BUCKET=bucket,
                    KEEP=keep, DELFAIL="", OWN_ACCOUNT=self.ACCOUNT, OWN_REGION=self.REGION)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        return p.stdout

    def test_b1019_only_a_rolled_back_stack_without_a_bucket_is_no_runner_for_the_word(self) -> None:
        self.assertEqual(self.bare("ROLLBACK_COMPLETE"), "RETURNED 0 act=delete no_runner=1\n", "with setup's tag")
        self.assertEqual(self.bare("ROLLBACK_COMPLETE", tags=""), "RETURNED 0 act=named no_runner=1\n", "without a tag")
        self.assertEqual(self.bare("ROLLBACK_COMPLETE", tagfail=b1018.THROTTLED), "RETURNED 0 act=named no_runner=1\n", "with tags that cannot be read")
        for state, act in (("CREATE_FAILED", "named"), ("DELETE_FAILED", "named"), ("ROLLBACK_FAILED", "named"), ("CREATE_COMPLETE", "named"),
                           ("UPDATE_ROLLBACK_COMPLETE", "named"), ("CREATE_IN_PROGRESS", "changing"), ("DELETE_IN_PROGRESS", "changing"),
                           ("ROLLBACK_IN_PROGRESS", "changing")):
            with self.subTest(state=state):
                self.assertEqual(self.bare(state), f"RETURNED 0 act={act} no_runner=0\n", "a stack in this state can still hold resources")
        for label, kw in (("no stack", {"exists": "0"}), ("--keep-runner", {"keep": "1"}), ("names its bucket", {"bucket": "hamh-setup-1-us-east-1"})):
            with self.subTest(case=label):
                self.assertEqual(self.bare("ROLLBACK_COMPLETE", **kw), "RETURNED 1 act= no_runner=0\n")


WORD_SNIPPET = r"""
warn() { printf 'WARN %s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*"
  AWS_OUT=""
  AWS_ERR=""
  AWS_RC=0
  case $LOOK in
    there) return 0 ;;
    gone) AWS_ERR="An error occurred (404) when calling the HeadBucket operation: Not Found" ;;
    *) AWS_ERR=$LOOK ;;
  esac
  AWS_RC=254
  return 254
}
ACCOUNT=$OWN_ACCOUNT
REGION=$OWN_REGION
RUNNER_LEFT=$LEFT
RN_EXISTS=$EXISTS
RN_NO_RUNNER=$NORUNNER
[ -z "$WORD" ] || ST_DATA=$(printf 'schema=1\nretained=%s' "$WORD")
ST_DIR=$OWN_DIR
ST_FILE=$OWN_FILE
full_runner_word
printf 'RC %s word=[%s]\n' "$?" "$(st_get retained)"
if [ -n "$OWN_FILE" ] && [ -f "$OWN_FILE" ]; then printf 'SAVED\n'; else printf 'NOT-SAVED\n'; fi
"""


class NoReceiptCase(HelperCase):
    """`full_runner_word` at the level of the helper: a run without a receipt, and each condition alone."""

    def word(self, word: str = "", left: str = "0", exists: str = "0", norunner: str = "0", receipt: bool = True, look: str = "gone") -> str:
        folder = self.tmp / "receipt-of-the-helper-case"
        target = folder / "direct.json"
        if target.exists():
            target.unlink()
        p = self.sh(WORD_SNIPPET, "lib", "json", "state", "runner", "full", WORD=word, LEFT=left, EXISTS=exists, NORUNNER=norunner, LOOK=look,
                    OWN_DIR=str(folder) if receipt else "", OWN_FILE=str(target) if receipt else "", OWN_ACCOUNT=self.ACCOUNT, OWN_REGION=self.REGION)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        return p.stdout

    def test_b1019_a_run_without_a_receipt_clears_nothing_and_writes_no_file(self) -> None:
        self.assertEqual(self.word(receipt=False), "RC 0 word=[]\nNOT-SAVED\n")
        self.assertEqual(self.word(), "RC 0 word=[]\nNOT-SAVED\n", "a receipt without the word is not written again")

    def test_b1019_each_condition_alone_decides(self) -> None:
        runner = f"stack {RUNNER} and bucket hamh-setup-1-us-east-1"
        look = f"CALL s3api head-bucket --bucket hamh-setup-1-us-east-1 --expected-bucket-owner {self.ACCOUNT}\n"
        self.assertEqual(self.word(runner), look + "RC 0 word=[]\nSAVED\n",
                         "TRIGGER PRESENT: no runner stack stands, none was retained and the bucket is gone: cleared and saved")
        self.assertEqual(self.word(f"stack {RUNNER}"), "RC 0 word=[]\nSAVED\n", "the word without a bucket: no look at a bucket")
        self.assertEqual(self.word(runner, exists="1", norunner="1"), look + "RC 0 word=[]\nSAVED\n", "a stack that is no runner")
        self.assertEqual(self.word(runner, left="1"), f"RC 0 word=[{runner}]\nNOT-SAVED\n", "this run retained a runner: no look")
        self.assertEqual(self.word(runner, exists="1"), f"RC 0 word=[{runner}]\nNOT-SAVED\n", "a runner stack stands: no look")
        for other in (NETWORK_WORD, f"stack {RUNNER}-other", f"stack {RUNNER}x and bucket b", f"a stack {RUNNER}"):
            with self.subTest(word=other):
                self.assertEqual(self.word(other), f"RC 0 word=[{other}]\nNOT-SAVED\n", "a word that does not name the runner stack stays")

    def test_b1019_the_bucket_the_word_names_decides_by_one_look(self) -> None:
        name = "hamh-setup-1-us-east-1"
        runner = f"stack {RUNNER} and bucket {name}"
        look = f"CALL s3api head-bucket --bucket {name} --expected-bucket-owner {self.ACCOUNT}\n"
        kept = "WARN " + KEPT_FOR_BUCKET.format(bucket=name, account=self.ACCOUNT, again="./setup.sh --full") + "\n"
        unread = "WARN " + UNREAD_BUCKET.format(bucket=name, why=THROTTLED_LOOK, again="./setup.sh --full") + "\n"
        for label, kw in (("no runner stack stands", {}), ("a stack that is no runner", {"exists": "1", "norunner": "1"})):
            with self.subTest(case=label):
                self.assertEqual(self.word(runner, look="there", **kw), look + kept + f"RC 0 word=[{runner}]\nNOT-SAVED\n", "the bucket exists")
                self.assertEqual(self.word(runner, look=THROTTLED_LOOK, **kw), look + unread + f"RC 0 word=[{runner}]\nNOT-SAVED\n", "the look failed")
                self.assertEqual(self.word(runner, look="gone", **kw), look + "RC 0 word=[]\nSAVED\n", "the bucket is gone")
        # a name that is no bucket name is not put into a call: the word is not this run's to judge
        for odd in (f"stack {RUNNER} and bucket a b", f"stack {RUNNER} and bucket a;b"):
            with self.subTest(word=odd):
                self.assertEqual(self.word(odd, look="gone"), f"RC 0 word=[{odd}]\nNOT-SAVED\n")


if __name__ == "__main__":
    unittest.main()
