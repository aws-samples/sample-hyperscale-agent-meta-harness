"""Issue 773 part A: the optional `testAuthority` of an accounts.json entry, read by scripts/lib/aws_target.py.

`{"level": "builders", "account": "<12 digits>", "region": "<Region>"}` on an entry of role `test` lets an operator's run of that entry's stage ask for the
stage's test-account access; the CDK app resolves it only for a stage whose stated kind is `test` and then gives the control-api function
`TEST_ACCOUNT_AUTHORITY=builders`. This file holds the deploy side of the file rules:

- the words are one table, infra/test/fixtures/test-authority.json, which infra/test/i773-test-authority.test.ts runs through the TypeScript rules
  (infra/lib/test-authority.ts); this file runs it through `aws_target.parse_test_authority`, so the two parsers cannot drift apart;
- an entry without the key has none (`Target.test_authority` is None), and the committed accounts.json names no such key;
- a refused value is a refusal of the whole file that names the entry, through `load` and through the command line.

The accounts and Regions are the fixture's own entry and another one built here from parts: the table names them only as `entry` and `other`.
"""

from __future__ import annotations

import json
import os
import subprocess  # nosec B404: tests start the script under test with argument lists, never a shell
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts" / "lib"))
import aws_target  # noqa: E402

TABLE = json.loads((REPO / "infra" / "test" / "fixtures" / "test-authority.json").read_text())
THREE = json.loads((REPO / "scripts" / "tests" / "fixtures" / "accounts-three.json").read_text())
# The fixture holds a history, an active and a test entry, in that order; the key goes on the third.
ENTRY = THREE["accounts"][2]
OTHER_ACCOUNT = "4444" + "5555" + "6666"
OTHER_REGION = "eu-west-1"


def fill(value):
    """A table value with `entry` and `other` replaced by the entry's own account or Region, or by another one."""
    if not isinstance(value, dict):
        return value
    out = dict(value)
    for key, own, other in (("account", ENTRY["account"], OTHER_ACCOUNT), ("region", ENTRY["region"], OTHER_REGION)):
        if out.get(key) == "entry":
            out[key] = own
        elif out.get(key) == "other":
            out[key] = other
    return out


def write_accounts(authority=None, *, role: str = "test", has_key: bool = False) -> Path:
    """The three-entry fixture with its third entry given `role` and, when asked, the key. For the role active the second entry becomes a test
    entry, so the file still holds one active entry."""
    accounts = [dict(a) for a in THREE["accounts"]]
    accounts[2]["role"] = role
    if role == "active":
        accounts[1]["role"] = "test"
    if has_key or authority is not None:
        accounts[2]["testAuthority"] = authority
    p = Path(tempfile.mkdtemp(prefix="test-authority-")) / "accounts.json"
    p.write_text(json.dumps({**THREE, "accounts": accounts}))
    return p


def cli(*args: str, accounts: Path) -> subprocess.CompletedProcess:
    env = {k: v for k, v in os.environ.items() if k not in ("HAMH_AWS_PROFILE", "HAMH_ACCOUNTS_FILE")}
    env["HAMH_ACCOUNTS_FILE"] = str(accounts)
    env["HAMH_AWS_PROFILE"] = ENTRY["profile"]
    return subprocess.run([sys.executable, str(REPO / "scripts" / "lib" / "aws_target.py"), *args], capture_output=True, text=True, env=env)  # nosec B603: argument list, no shell, the interpreter and a repository script  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here from the interpreter, the script under test and fixed words, never a shell string


def good() -> dict:
    return fill(TABLE["accept"][0]["testAuthority"])


class SharedTable(unittest.TestCase):
    def test_i773_every_accepted_value_parses_to_the_entrys_own_account_and_region(self) -> None:
        self.assertGreaterEqual(len(TABLE["accept"]), 1)
        for row in TABLE["accept"]:
            with self.subTest(row["why"]):
                got = aws_target.parse_test_authority(fill(row["testAuthority"]), "accounts.json accounts[2]", row["role"], ENTRY["account"], ENTRY["region"])
                self.assertEqual(got, aws_target.TestAuthority(level="builders", account=ENTRY["account"], region=ENTRY["region"]))

    def test_i773_every_refused_value_is_refused_with_the_reason_of_the_table_and_the_place_in_the_file(self) -> None:
        self.assertGreaterEqual(len(TABLE["refuse"]), 10)
        for row in TABLE["refuse"]:
            with self.subTest(row["why"]):
                with self.assertRaises(aws_target.TargetError) as cm:
                    aws_target.parse_test_authority(fill(row["testAuthority"]), "accounts.json accounts[2]", row["role"], ENTRY["account"], ENTRY["region"])
                self.assertTrue(str(cm.exception).startswith("accounts.json accounts[2]: " + row["reason"]), str(cm.exception))
                self.assertEqual(str(cm.exception).count(". "), 0, "one sentence: " + str(cm.exception))


    def test_i773_a_value_that_is_no_object_is_refused_with_the_whole_sentence_of_the_table_and_no_refusal_holds_an_angle_bracket(self) -> None:
        # The security scan reads a string with angle brackets as markup; the sentence shows the key's form in words, as the TypeScript parser does.
        self.assertNotRegex(TABLE["wholeRefusal"], "[<>]")
        for raw in ("builders", ["builders"], None, 7):
            with self.subTest(repr(raw)):
                with self.assertRaises(aws_target.TargetError) as cm:
                    aws_target.parse_test_authority(raw, "accounts.json accounts[2]", "test", ENTRY["account"], ENTRY["region"])
                self.assertEqual(str(cm.exception), "accounts.json accounts[2]: " + TABLE["wholeRefusal"])
        for row in TABLE["refuse"]:
            with self.subTest(row["why"]):
                with self.assertRaises(aws_target.TargetError) as cm:
                    aws_target.parse_test_authority(fill(row["testAuthority"]), "accounts.json accounts[2]", row["role"], ENTRY["account"], ENTRY["region"])
                self.assertNotRegex(str(cm.exception).replace("accounts[2]", ""), "[<>]")


class TheKey(unittest.TestCase):
    def test_i773_the_committed_accounts_file_names_no_test_authority(self) -> None:
        self.assertNotIn("testAuthority", (REPO / "accounts.json").read_text())
        for t in aws_target.load(REPO / "accounts.json"):
            self.assertIsNone(t.test_authority, t.profile)

    def test_i773_an_entry_without_the_key_has_none(self) -> None:
        for t in aws_target.load(write_accounts()):
            self.assertIsNone(t.test_authority, t.profile)

    def test_i773_a_test_entry_with_the_key_carries_it_and_its_other_fields_do_not_change(self) -> None:
        plain = aws_target.load(write_accounts())[2]
        named = aws_target.load(write_accounts(good()))[2]
        self.assertEqual(named.test_authority, aws_target.TestAuthority(level="builders", account=ENTRY["account"], region=ENTRY["region"]))
        self.assertEqual(named.core(), plain.core())
        self.assertEqual((named.azs, named.az_ids, named.invocation_logging), (plain.azs, plain.az_ids, plain.invocation_logging))
        p = cli("get", "account", accounts=write_accounts(good()))
        self.assertEqual((p.returncode, p.stdout.strip()), (0, ENTRY["account"]))

    def test_i773_a_refused_value_is_a_refusal_of_the_whole_file_that_names_the_entry(self) -> None:
        for row in TABLE["refuse"]:
            with self.subTest(row["why"]):
                path = write_accounts(fill(row["testAuthority"]), role=row["role"], has_key=True)
                with self.assertRaises(aws_target.TargetError) as cm:
                    aws_target.load(path)
                self.assertTrue(str(cm.exception).startswith("accounts.json accounts[2]: " + row["reason"]), str(cm.exception))
                p = cli("get", "account", accounts=path)
                self.assertEqual((p.returncode, p.stdout), (2, ""))
                self.assertIn(row["reason"], p.stderr)


if __name__ == "__main__":
    unittest.main()
