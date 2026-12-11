"""The account-file step of the full setup and its consent.

The audit's prototype had a helper that derives the account-file entry from `aws sts get-caller-identity` and `aws ec2 describe-availability-zones`.
Setup already does this: `pf_zones` (scripts/setup/preflight.sh) reads both answers and hands them to `acct_generate` (scripts/setup/accounts.sh), which
makes the entry in memory (ACCT_JSON, ACCT_DIGEST, ACCT_KEY) with no AWS call and no file. The file is written only after the person's yes: the runner
route writes it under the receipt folder and uploads it as `config/accounts-<12>.json` (`rn_upload` of runner.sh), the local route writes it for the deploy
engine (`full_local_flow` of full.sh). The cases here add what the existing tests (AccountsGeneratorCase of test_setup_full_units.py,
ConfirmationCase of test_setup_full_wizard.py) did not hold:

  stable      the entry for the fixed answers of the stand-in account (its caller identity and its zone list, in the text form setup's query gives) is
              byte for byte the committed expected file with the operator, in two fresh shells, and its digest names the key;
  refusals    an unsupported Region and a Region with no zone AgentCore supports are refused with one line on stderr, exit 1 and nothing set;
  consent     on a terminal, while the one question waits, the stand-in account has seen read calls only, no account file exists in the temporary HOME or
              in the bucket, and no receipt folder exists; a no ends with exit 4 and leaves all of that so; a yes uploads the account file after the
              answer and starts the deploy build after the upload.

The cases run the real helpers and the real setup.sh against the stand-in AWS CLI (setup_fake_aws.py) in a temporary HOME; nothing reaches AWS.

Run on a Linux machine with the tools pinned in `tools.lock`:
  $HAMH_PYTHON -m unittest discover -s scripts/tests -p test_i551_account_entry.py
"""

from __future__ import annotations

import hashlib
import json
import unittest
from pathlib import Path

import setup_fake_aws
from setup_full_support import golden_accounts, is_mutating, normalize
from setup_waits import limit
from test_setup_full_units import HelperCase
from test_setup_full_wizard import FullWizardBase

FIXTURES = setup_fake_aws.FIXTURES
ACCOUNT = setup_fake_aws.ACCOUNT
CALLER = f"arn:aws:iam::{ACCOUNT}:user/setup-test"  # who the stand-in's get-caller-identity answers


def zone_text(region: str) -> str:
    """What `describe-availability-zones --query 'AvailabilityZones[].[ZoneName,ZoneId]' --output text` prints for the fixture of the Region."""
    rows = json.loads((FIXTURES / f"ec2-describe-availability-zones-{region}.json").read_text())["AvailabilityZones"]
    return "".join(f"{z['ZoneName']}\t{z['ZoneId']}\n" for z in rows)


class EntryCase(HelperCase):
    def generate(self, region: str, zones: str, caller: str = CALLER):
        out = self.repo / "out.json"
        if out.exists():
            out.unlink()
        return self.sh('acct_generate "$ACCT" "$REG" hamh-setup "$AZ" 1 read-only "$CALLER" || exit $?\n'
                       'printf "%s" "$ACCT_JSON" > out.json\nprintf "%s\\n%s\\n" "$ACCT_DIGEST" "$ACCT_KEY"', "lib", "accounts",
                       ACCT=ACCOUNT, REG=region, AZ=zones, CALLER=caller)

    def test_i551_the_entry_for_fixed_sts_and_zone_answers_is_byte_stable(self) -> None:
        for region in ("us-east-1", "us-west-2"):
            with self.subTest(region):
                want = golden_accounts(region)
                seen = []
                for _ in range(2):
                    p = self.generate(region, zone_text(region))
                    self.assertEqual(p.returncode, 0, p.stderr)
                    self.assertEqual(p.stderr, "")
                    body = (self.repo / "out.json").read_bytes()
                    self.assertEqual(body, want, "the entry is the committed expected file with the caller as its operator")
                    digest, key = p.stdout.splitlines()
                    self.assertEqual(digest, hashlib.sha256(body).hexdigest())
                    self.assertEqual(key, f"config/accounts-{digest[:12]}.json")
                    seen.append(p.stdout)
                self.assertEqual(seen[0], seen[1])
        self.assertEqual(self.calls(), [], "the generator makes no AWS call")

    def test_i551_the_order_of_the_zone_answer_does_not_change_the_entry(self) -> None:
        lines = zone_text("us-east-1").splitlines(keepends=True)
        p = self.generate("us-east-1", "".join(reversed(lines)))
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertEqual((self.repo / "out.json").read_bytes(), golden_accounts("us-east-1"))

    def assert_refused_with_one_line(self, p, *words: str) -> None:
        self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
        lines = p.stderr.splitlines()
        self.assertEqual(len(lines), 1, p.stderr)
        for w in words:
            self.assertIn(w, lines[0])
        self.assertFalse((self.repo / "out.json").exists(), "nothing is made from a refused answer")

    def test_i551_an_unsupported_region_is_refused_with_one_line(self) -> None:
        p = self.generate("eu-west-1", zone_text("eu-west-1"))
        self.assert_refused_with_one_line(p, "us-east-1", "us-west-2", "eu-west-1")

    def test_i551_a_region_with_no_supported_zone_is_refused_with_one_line(self) -> None:
        p = self.generate("us-east-1", "us-east-1a\tuse1-az6\nus-east-1e\tuse1-az3\nus-east-1f\tuse1-az5\n")
        self.assert_refused_with_one_line(p, "no Availability Zone", "us-east-1", "use1-az1")

    def test_i551_an_empty_zone_answer_is_refused_with_one_line(self) -> None:
        p = self.generate("us-west-2", "")
        self.assert_refused_with_one_line(p, "no Availability Zone", "us-west-2")


class ConsentCase(FullWizardBase):
    """The one question of the full setup on a terminal, with the stand-in account behind it (FullWizardBase skips it on a host with no pseudo-terminal)."""

    def account_files(self) -> list:
        """Every account file setup made: in the temporary HOME (the receipt folder and anywhere else) and in the bucket of the stand-in account."""
        local = sorted(str(p.relative_to(self.home)) for p in self.home.rglob("accounts*.json"))
        bucket = sorted(k for k in self.world().get("versions", {}).get(self.bucket, {}) if k.startswith("config/accounts-") and self.s3_exists(k))
        return local + [f"s3://{self.bucket}/{k}" for k in bucket]

    def assert_nothing_made(self) -> None:
        self.assertEqual(self.mutations(), [], "the account was changed before the person's yes")
        self.assertEqual(self.account_files(), [], "an account file was written before the person's yes")
        self.assertFalse((self.home / ".config" / "ham" / "setup").exists(), "the receipt folder was made before the person's yes")
        self.assertEqual(self.count_calls("codebuild", "start-build"), 0)
        self.assertFalse(self.installed().exists())

    def at_the_question(self, *extra: str):
        r = self.tty("--full", *self.GIVEN, *extra)
        self.assertEqual(r.converse(stop_at="deploy"), "deploy", r.text)
        # what setup read to make the entry: who the credentials are and the zones of the Region
        self.assertGreaterEqual(self.count_calls("sts", "get-caller-identity"), 1)
        self.assertGreaterEqual(self.count_calls("ec2", "describe-availability-zones"), 1)
        self.assertIn("account file", r.text)
        self.assert_nothing_made()
        return r

    def test_i551_nothing_is_written_or_deployed_while_the_question_waits_and_a_no_keeps_it_so(self) -> None:
        r = self.at_the_question()
        r.send("n")
        self.assertEqual(r.finish(), 4, r.text)
        self.assertIn("Nothing was created", r.text)
        self.assert_nothing_made()

    def test_i551_after_a_yes_the_account_file_goes_up_before_the_deploy_starts(self) -> None:
        r = self.at_the_question("--keep-runner")  # the bucket stays after the run, so the uploaded file can be read
        asked_after = len(self.calls())
        r.send("y")
        self.assertIsNone(r.converse(timeout=limit(60)), r.text)
        self.assertEqual(r.finish(timeout=limit(120)), 0, r.text)
        later = [normalize(c) for c in self.calls()[asked_after:]]
        upload = [i for i, c in enumerate(later) if c[:2] == ["s3api", "put-object"] and "config/accounts-" in " ".join(c)]
        start = [i for i, c in enumerate(later) if c[:2] == ["codebuild", "start-build"]]
        self.assertEqual(len(upload), 1, "the account file goes up once, after the answer")
        self.assertEqual(len(start), 1)
        self.assertLess(upload[0], start[0], "the deploy build starts only after the account file is uploaded")
        self.assertTrue(all(not is_mutating(c) for c in self.calls()[:asked_after]))
        key = later[upload[0]][later[upload[0]].index("--key") + 1]
        self.assertEqual(self.s3_bytes(key), golden_accounts("us-east-1"), "the uploaded file is the entry made from the fixed answers")


if __name__ == "__main__":
    unittest.main()
