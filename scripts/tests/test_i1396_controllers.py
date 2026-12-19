"""Issue 1396: the stage's controller roles.

The optional `controllers` of an account-file entry lists IAM role ARNs of the entry's own account (`arn:aws:iam::<account>:role/<name>` or with a path).
control-api lets the sessions of these roles use every run route on any run of the stage (`CONTROLLER_PRINCIPALS`). Two readers hold one rule, with the same
words: infra/lib/operator.ts `parseControllers` (infra/test/i1396-controllers.test.ts) and scripts/lib/aws_target.py `parse_controllers` (this file).

`setup.sh --controller-roles ARN[,ARN]` (or `off`) of the full setup and of `--update` writes the list into the account file it generates, in the pattern of
`--default-engine`: the shape is checked before any AWS call, preflight refuses a role of another account than the target, an update keeps the stage's own list
(the output `ControllerPrincipals` of the control stack) unless the option names another, and the plan says `controller roles: <list>`. The cases run the real
`setup.sh` and `scripts/setup/*.sh` against the stand-in AWS CLI of setup_fake_aws.py; no case reaches AWS.
"""

from __future__ import annotations

import hashlib
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path

import setup_fake_aws
from setup_full_support import FullBase, golden_accounts
from test_setup_default_model import ModelListCheckout
from test_setup_full_state import StateBase
from test_setup_script import REPO, SCRIPT

sys.path.insert(0, str(REPO / "scripts" / "lib"))
import aws_target  # noqa: E402

ACCOUNT = setup_fake_aws.ACCOUNT
# Another account, built from the stand-in's at run time: its digits turned.
OTHER = ACCOUNT[::-1] if ACCOUNT[::-1] != ACCOUNT else ACCOUNT.replace(ACCOUNT[0], "9" if ACCOUNT[0] != "9" else "8")
EXAMPLE = json.loads((REPO / "fixtures" / "setup" / "accounts-generated.json").read_text())
MARK = '      "invocationLogging": "read-only"\n'


def role(name: str, account: str = ACCOUNT) -> str:
    return f"arn:aws:iam::{account}:role/{name}"


def with_controllers(roles: list[str]) -> bytes:
    """The golden account file of a default setup with the entry's `controllers`, the last member the generator writes."""
    text = golden_accounts("us-east-1").decode()
    assert MARK in text
    tail = '      "invocationLogging": "read-only",\n      "controllers": ' + json.dumps(roles)
    return text.replace(MARK, tail + "\n", 1).encode()


def key_of(body: bytes) -> str:
    return f"config/accounts-{hashlib.sha256(body).hexdigest()[:12]}.json"


def entry_with(value) -> dict:
    e = dict(EXAMPLE["accounts"][0])
    e["account"] = ACCOUNT
    e["controllers"] = value
    return e


class ReaderCase(unittest.TestCase):
    """scripts/lib/aws_target.py reads the field as infra/lib/operator.ts does."""

    def write(self, value) -> Path:
        d = Path(tempfile.mkdtemp(prefix="i1396-controllers-"))
        p = d / "accounts.json"
        p.write_text(json.dumps({**EXAMPLE, "accounts": [entry_with(value)]}))
        return p

    def test_i1396_an_entry_keeps_the_role_arns_of_its_own_account(self) -> None:
        want = [role("neutral-controller"), role("automation/neutral-runner")]
        t = aws_target.load(self.write(want))[0]
        self.assertEqual(t.controllers, want)
        self.assertEqual(aws_target.parse_controllers(want, ACCOUNT, "accounts[0]"), want)
        e = dict(EXAMPLE["accounts"][0])
        self.assertNotIn("controllers", e)

    def test_i1396_an_entry_without_the_field_has_none(self) -> None:
        d = Path(tempfile.mkdtemp(prefix="i1396-none-"))
        p = d / "accounts.json"
        e = dict(EXAMPLE["accounts"][0])
        e["account"] = ACCOUNT
        p.write_text(json.dumps({**EXAMPLE, "accounts": [e]}))
        self.assertIsNone(aws_target.load(p)[0].controllers)

    def test_i1396_another_account_a_user_an_sts_arn_a_pattern_a_repeat_and_no_list_are_refused_in_the_words_of_infra(self) -> None:
        bad = [
            [role("neutral-controller", OTHER)],
            [f"arn:aws:iam::{ACCOUNT}:user/neutral-user"],
            [f"arn:aws:sts::{ACCOUNT}:assumed-role/neutral-controller/runner"],
            [role("neutral-*")],
            # A comma is in the IAM name set, but the setting CONTROLLER_PRINCIPALS is comma separated: such an ARN would be split in two.
            [role("neutral,controller")],
            [role("neutral-controller"), role("neutral-controller")],
            [],
            role("neutral-controller"),
            [5],
        ]
        for value in bad:
            with self.subTest(value=value):
                with self.assertRaises(aws_target.TargetError) as caught:
                    aws_target.load(self.write(value))
                self.assertRegex(str(caught.exception), r"accounts\[0\]: controllers")
        with self.assertRaises(aws_target.TargetError) as caught:
            aws_target.parse_controllers([role("x", OTHER)], ACCOUNT, "accounts[1]")
        self.assertEqual(
            str(caught.exception),
            f"accounts[1]: controllers[0] {json.dumps(role('x', OTHER))} is not an IAM role ARN of the account {ACCOUNT} "
            f"(arn:aws:iam::{ACCOUNT}:role/NAME or role/PATH/NAME, with no wildcard and no comma)",
        )
        with self.assertRaises(aws_target.TargetError) as caught:
            aws_target.parse_controllers([role("a"), role("a")], ACCOUNT, "accounts[1]")
        self.assertEqual(str(caught.exception), f"accounts[1]: controllers[1] {json.dumps(role('a'))} is named twice")
        with self.assertRaises(aws_target.TargetError) as caught:
            aws_target.parse_controllers([], ACCOUNT, "accounts[1]")
        self.assertEqual(str(caught.exception), f"accounts[1]: controllers must be a nonempty list of IAM role ARNs of the account {ACCOUNT}")

    def test_d1396fix_the_refusal_holds_no_angle_bracket_and_says_the_words_of_infra(self) -> None:
        # The code-scanning gate reads `<name>` in the template string of infra/lib/operator.ts as HTML; both readers say NAME and PATH.
        with self.assertRaises(aws_target.TargetError) as caught:
            aws_target.parse_controllers([role("x", OTHER)], ACCOUNT, "accounts[1]")
        self.assertNotIn("<", str(caught.exception))
        self.assertNotIn(">", str(caught.exception))
        self.assertEqual(
            str(caught.exception),
            f"accounts[1]: controllers[0] {json.dumps(role('x', OTHER))} is not an IAM role ARN of the account {ACCOUNT} "
            f"(arn:aws:iam::{ACCOUNT}:role/NAME or role/PATH/NAME, with no wildcard and no comma)",
        )


class FlagCase(ModelListCheckout, FullBase):
    def test_i1396_the_help_lists_the_controller_roles_option(self) -> None:
        p = self.run_setup("--help")
        self.assertEqual(p.returncode, 0, self.out(p))
        flat = " ".join(p.stdout.split())
        self.assertIn("--controller-roles ARN[,ARN]", flat)

    def test_i1396_the_roles_go_into_the_account_file_and_the_plan_names_them(self) -> None:
        roles = [role("neutral-controller"), role("automation/neutral-runner")]
        p = self.run_full(*self.ARGS, "--keep-runner", "--controller-roles", ",".join(roles))
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_controllers(roles)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1396_the_plan_names_the_controller_roles_only_when_the_stage_has_them(self) -> None:
        roles = [role("neutral-controller"), role("automation/neutral-runner")]
        p = self.run_full(*self.ARGS, "--controller-roles=" + ",".join(roles), "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"controller roles: {roles[0]}, {roles[1]}.", " ".join(p.stdout.split()))
        q = self.run_full(*self.ARGS, "--dry-run")
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertNotIn("controller roles:", q.stdout)

    def test_i1396_without_the_option_or_with_off_the_account_file_is_the_golden_file(self) -> None:
        for extra in (("--controller-roles", "off"), ()):
            with self.subTest(extra=extra):
                p = self.run_full(*self.ARGS, "--keep-runner", *extra)
                self.assertEqual(p.returncode, 0, self.out(p))
                want = golden_accounts("us-east-1")
                self.assertEqual(self.s3_bytes(key_of(want)), want)
                self.assertNotIn(b"controllers", want)
                self.assertNotIn("controller roles:", p.stdout)

    def test_i1396_a_role_of_another_account_stops_preflight_before_anything_is_made(self) -> None:
        p = self.run_full(*self.ARGS, "--keep-runner", "--controller-roles", role("neutral-controller", OTHER))
        self.assertEqual(p.returncode, 1, self.out(p))
        self.assertIn(role("neutral-controller", OTHER), p.stderr + p.stdout)
        self.assertIn(ACCOUNT, p.stderr + p.stdout)
        folder = self.state / "s3" / self.bucket / "config"
        self.assertEqual(sorted(folder.glob("accounts-*.json")) if folder.is_dir() else [], [], "no account file was written")


class RefusalCase(ModelListCheckout, FullBase):
    def usage(self, *args: str):
        p = self.run_full("--full", "--profile", "work", "--region", "us-east-1", "--yes", "--acknowledge-costs", *args)
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertEqual(self.calls(), [], "a usage error comes before any AWS call")
        return p

    def test_i1396_a_value_that_is_no_role_arn_is_a_usage_error_that_names_it(self) -> None:
        for bad in (f"arn:aws:iam::{ACCOUNT}:user/neutral-user", f"arn:aws:sts::{ACCOUNT}:assumed-role/neutral-controller/runner",
                    role("neutral-*"), role("neutral=a,") + "x", "neutral-controller", f"{role('a')},,{role('b')}", f"{role('a')} {role('b')}"):
            with self.subTest(value=bad):
                err = self.usage("--controller-roles", bad).stderr
                self.assertIn("--controller-roles", err)
                self.assertIn("arn:aws:iam::<account>:role/<name>", err)

    def test_i1396_a_value_is_required(self) -> None:
        self.assertIn("--controller-roles needs a value", self.usage("--controller-roles").stderr)
        self.assertIn("--controller-roles has an empty value", self.usage("--controller-roles", "").stderr)

    def test_d1396fix_a_role_named_twice_is_a_usage_error_before_any_aws_call(self) -> None:
        # The readers of the account file (infra/lib/operator.ts, scripts/lib/aws_target.py) refuse a repeat; setup says so before it calls AWS.
        for value in (f"{role('neutral-controller')},{role('neutral-controller')}",
                      f"{role('a')},{role('automation/b')},{role('a')}"):
            with self.subTest(value=value):
                err = self.usage("--controller-roles", value).stderr
                self.assertIn("--controller-roles lists", err)
                self.assertIn("twice", err)

    def test_d1396fix_a_role_part_with_a_comma_fails_the_shape_check(self) -> None:
        # The value is split on commas first, so the shape check alone holds the rule the two readers state: no comma in a part.
        text = SCRIPT.read_text()
        m = re.search(r"(?ms)^setup_controller_role_shape\(\) \{.*?^\}\n", text)
        self.assertIsNotNone(m, "setup_controller_role_shape is not defined in setup.sh")
        check = self.tmp / "role-shape.sh"
        check.write_text(m.group(0) + 'setup_controller_role_shape "$1"\n')

        def shape(value: str) -> int:
            p = self.run_setup(value, script=check)
            self.assertEqual(p.stderr, "")
            return p.returncode

        self.assertEqual(shape(role("neutral-controller")), 0)
        self.assertEqual(shape(role("automation/neutral-runner")), 0)
        for bad in (role("neutral,controller"), role("automation,x/neutral-runner"), role("neutral-controller,")):
            with self.subTest(value=bad):
                self.assertNotEqual(shape(bad), 0)

    def test_i1396_status_doctor_teardown_and_the_client_setup_refuse_the_option(self) -> None:
        for command in ("--status", "--doctor", "--teardown"):
            with self.subTest(command=command):
                p = self.run_setup(command, "--controller-roles", role("x"), "--profile", "work", "--region", "us-east-1")
                self.assertEqual(p.returncode, 2, self.out(p))
                self.assertIn(f"{command} does not take --controller-roles", p.stderr)
                self.assertEqual(self.calls(), [])
        art = self.make_artifact()
        p = self.run_setup("--client-only", "--from", str(art), "--controller-roles", role("x"), "--yes", "--profile", "work", "--region", "us-east-1")
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertIn("--client-only does not take --controller-roles", p.stderr)


class UpdateCase(ModelListCheckout, StateBase):
    UPDATE = ("--update", "--profile", "work", "--region", "us-east-1", "--yes", "--keep-runner")

    def deployed_with(self, output: str | None) -> None:
        self.assertEqual(self.run_full(*self.ARGS, "--keep-runner").returncode, 0)
        if output is not None:
            w = self.open_world()
            w.w["stacks"]["hamh-direct-control"]["outputs"]["ControllerPrincipals"] = output
            w.save()
        self.commit_more()

    def test_i1396_an_update_keeps_the_roles_the_stage_has(self) -> None:
        roles = [role("neutral-controller"), role("automation/neutral-runner")]
        self.deployed_with(",".join(roles))
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_controllers(roles)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1396_an_update_with_the_option_replaces_them_and_off_removes_them(self) -> None:
        self.deployed_with(role("neutral-controller"))
        p = self.run_full(*self.UPDATE, "--controller-roles", role("neutral-other"))
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_controllers([role("neutral-other")])
        self.assertEqual(self.s3_bytes(key_of(want)), want)
        p = self.run_full(*self.UPDATE, "--controller-roles", "off")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = golden_accounts("us-east-1")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1396_an_update_of_a_stage_without_the_output_writes_no_field(self) -> None:
        self.deployed_with(None)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        want = golden_accounts("us-east-1")
        self.assertEqual(self.s3_bytes(key_of(want)), want)


if __name__ == "__main__":
    unittest.main()
