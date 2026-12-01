"""Three small points that its check named, against the stand-in AWS CLI and at the level of the helper.

- `NowTextCase`: `rn_runner_now_text`, the sentence of a run that ends early, with a stand-in for setup's call function. Only the whole answer 0 of
  the read is named as "holds no resource"; a count above 0, an answer that is not one count (two lines, nothing, None, 00, a sign, a word) and a
  refused read all leave "stays installed". The stand-in account answers one count, so these answers are played here.
- `KeepRunnerCase`: `./setup.sh --full --keep-runner` on a deployed stage with the runner stack left in REVIEW_IN_PROGRESS installs no runner and
  reads nothing, so it names the state without the sentence "Before setup installs the runner, it reads what the stack holds."
- `KeptClientConditionCase`: `full_kept_client` asks the receipt for a client of this commit AND of this account file that was not installed. A
  client that was downloaded for another account file is not the kept client.
"""

from __future__ import annotations

import unittest

import test_setup_b1012_runner_stack_left_deployed as b1012
from test_setup_full_units import HelperCase

RUNNER = b1012.RUNNER
DENIED = b1012.DENIED
STAYS = f"The runner stack {RUNNER} stays installed"
NOT_COUNTED = "is not counted here as an installed runner"
NOT_A_COUNT = ("0\n3", "0\n0", "", "None", "00", "0 3", "-1", "1.5", "abc", "100\n37", "0\n", " 0", "0\t0")
NOW_SNIPPET = r'''
say() { printf '%s\n' "$*"; }
aws_run() {
  printf 'CALL %s\n' "$*" >&2
  AWS_ERR=""
  AWS_RC=0
  case "$1 $2" in
    "cloudformation describe-stacks") AWS_OUT=REVIEW_IN_PROGRESS ;;
    "cloudformation list-stack-resources")
      if [ -n "$REFUSED" ]; then AWS_OUT=""; AWS_ERR=$REFUSED; AWS_RC=254; return 254; fi
      AWS_OUT=$ANSWER ;;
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
RUNNER_LEFT=$LEFT
rn_runner_now_text
printf '\nRC %s\n' "$?"
'''
KEPT_SNIPPET = r'''
ST_DATA=$(printf 'schema=1\nclientCommit=%s\nclientConfig=%s\nstate=%s' "$HAS_COMMIT" "$HAS_CONFIG" "$HAS_STATE")
SRC_COMMIT=$THIS_COMMIT
ACCT_DIGEST=$THIS_CONFIG
if full_kept_client; then printf 'KEPT yes\n'; else printf 'KEPT no\n'; fi
'''


class NowTextCase(HelperCase):
    """`rn_runner_now_text` over the answers of the read that the stand-in account does not give."""

    NO_RUNNER = f"The stack {RUNNER} was REVIEW_IN_PROGRESS when this run looked at it and holds no resource: no runner is installed."

    def now(self, answer: str = "", exists: str = "1", bucket: str = "", known: str = "REVIEW_IN_PROGRESS", refused: str = "", left: str = "0"):
        return self.sh(NOW_SNIPPET, "lib", "runner", ANSWER=answer, EXISTS=exists, BUCKET=bucket, KNOWN=known, REFUSED=refused, LEFT=left,
                       OWN_ACCOUNT=self.ACCOUNT, OWN_REGION=self.REGION)

    def test_b1012_the_whole_answer_0_is_named_as_no_runner(self) -> None:
        p = self.now("0")
        self.assertEqual(p.stdout, self.NO_RUNNER + "\nRC 0\n", p.stdout + p.stderr)
        self.assertEqual(p.stderr.count("CALL cloudformation list-stack-resources"), 1)
        self.assertEqual(p.stderr.count("CALL "), 1, "one call, the read")

    def test_b1012_any_other_answer_is_never_called_empty(self) -> None:
        for answer in ("1", "7", "100") + NOT_A_COUNT:
            with self.subTest(answer=answer):
                p = self.now(answer)
                self.assertEqual(p.stdout, f"{STAYS}.\nRC 0\n", p.stdout + p.stderr)
                self.assertNotIn("holds no resource", p.stdout + p.stderr)
        with self.subTest(answer="refused"):
            p = self.now("0", refused=DENIED)
            self.assertEqual(p.stdout, f"{STAYS}.\nRC 0\n", p.stdout + p.stderr)

    def test_b1012_every_other_stack_is_not_read(self) -> None:
        for label, kw, want in (("names a bucket", {"bucket": "hamh-setup-1-us-east-1"}, f"{STAYS}.\n"),
                                ("another state", {"known": "ROLLBACK_COMPLETE"}, f"{STAYS}.\n"),
                                ("no look", {"known": ""}, f"{STAYS}.\n"),
                                ("no stack", {"exists": "0"}, "No runner is installed.\n"),
                                ("retained", {"left": "1"}, "The runner could not be removed and is listed above as RETAINED.\n")):
            with self.subTest(case=label):
                p = self.now("0", **kw)
                self.assertEqual(p.stdout, want + "RC 0\n", p.stdout + p.stderr)
                self.assertEqual(p.stderr.count("CALL "), 0)


class KeepRunnerCase(b1012.DeployedBase):
    """A full setup on a deployed stage that keeps the runner installs none: it does not say what setup does before it installs one."""

    def test_b1012_keep_runner_on_a_deployed_stage_names_the_state_without_the_sentence_about_an_install(self) -> None:
        self.seed_stack(status="REVIEW_IN_PROGRESS")
        p = self.run_full(*self.ARGS, "--keep-runner")
        said = self.said(p)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(said.count(NOT_COUNTED), 1, "the state is named once:\n" + self.out(p))
        self.assertNotIn(b1012.INSTALLS_LATER, said, "this run installs no runner and reads nothing")
        self.assertLess(said.index(NOT_COUNTED), said.index("== The stage is already deployed"), "where it was said before")
        self.assert_nothing_removed(reads=0)


class KeptClientConditionCase(HelperCase):
    """`full_kept_client`: the commit, the account file and the state of the receipt all decide."""

    def kept(self, has_commit: str = "c1", has_config: str = "d1", has_state: str = "built", commit: str = "c1", config: str = "d1") -> str:
        p = self.sh(KEPT_SNIPPET, "lib", "state", "runner", "full", HAS_COMMIT=has_commit, HAS_CONFIG=has_config, HAS_STATE=has_state,
                    THIS_COMMIT=commit, THIS_CONFIG=config)
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        return p.stdout.strip()

    def test_b1012_a_client_of_this_commit_and_this_account_file_that_was_not_installed_is_the_kept_client(self) -> None:
        self.assertEqual(self.kept(), "KEPT yes", "TRIGGER PRESENT: the snippet reaches the function and the receipt's data")

    def test_b1012_a_client_downloaded_for_another_account_file_is_not_the_kept_client(self) -> None:
        self.assertEqual(self.kept(has_config="d0"), "KEPT no")
        self.assertEqual(self.kept(has_config=""), "KEPT no", "a receipt that names no account file for its client")

    def test_b1012_a_client_of_another_commit_or_one_that_was_installed_is_not_the_kept_client(self) -> None:
        self.assertEqual(self.kept(has_commit="c0"), "KEPT no")
        self.assertEqual(self.kept(has_state="installed"), "KEPT no")


if __name__ == "__main__":
    unittest.main()
