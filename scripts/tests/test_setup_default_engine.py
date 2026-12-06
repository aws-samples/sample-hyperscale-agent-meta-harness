"""`setup.sh --default-engine`: the stage's own default engine (issue 1065).

A run uses the stage's default engine when the user names none (no `--engine` and no `default_engine`). `--default-engine NAME` of the full setup and of `--update`
writes the engine's id into the account file it generates (the optional `defaultEngine` of the entry; infra/lib/config.ts reads it, the CDK app hands it to the
control-api function as `HAMH_DEFAULT_ENGINE`). The value is `cline` or `opencode`, in any case; `off` leaves the field out, so the stage names no engine and a run
uses the built-in default. The cases run the real `setup.sh` and `scripts/setup/*.sh` against the stand-in AWS CLI of setup_fake_aws.py:

- the account file carries `defaultEngine` only when the flag names an engine, so the golden file of a default setup is what it was;
- a value that is no engine, an empty value and the flag with `--client-only`, `--status`, `--doctor` or `--teardown` are usage errors before any AWS call;
- an update keeps the default engine the stage has (the output `DefaultEngine` of the control stack) unless the flag names another, and `off` removes it;
- the check of that kept value (`pf_engine_known` of preflight.sh) takes one whole engine id of this release as it is written, and refuses every other value,
  two ids in one value among them.
"""

from __future__ import annotations

import hashlib
import json
import re
import subprocess  # nosec B404: the helper case starts bash with an argument list, never a shell string built from input
import unittest

from setup_full_support import FullBase, golden_accounts
from setup_waits import limit
from test_setup_default_model import ModelListCheckout
from test_setup_full_state import StateBase
from test_setup_script import BASH, REPO

OPUS = "us.anthropic.claude-opus-5-5"
MARK = '      "invocationLogging": "read-only"\n'


def with_fields(**fields: str) -> bytes:
    """The golden account file of a default setup with the members the flags give, in the order the generator writes them."""
    text = golden_accounts("us-east-1").decode()
    assert MARK in text
    tail = '      "invocationLogging": "read-only"'
    for key in ("defaultModel", "defaultEngine"):
        if key in fields:
            tail += f',\n      "{key}": {json.dumps(fields[key])}'
    return text.replace(MARK, tail + "\n", 1).encode()


def key_of(body: bytes) -> str:
    return f"config/accounts-{hashlib.sha256(body).hexdigest()[:12]}.json"


def account_files(case: FullBase) -> dict[str, bytes]:
    """Every account file the stand-in bucket holds (config/accounts-*.json), whoever wrote it. A file is stored under the key of its own bytes, so
    a read of the golden file's key alone reads the file an earlier run of the same test wrote, not the one this run wrote."""
    folder = case.state / "s3" / case.bucket / "config"
    return {p.name: p.read_bytes() for p in sorted(folder.glob("accounts-*.json"))}


def assert_no_engine_written(case: FullBase, p) -> None:
    """`off` leaves the stage with no engine: no account file the bucket holds names one, and the run's output names none."""
    files = account_files(case)
    case.assertTrue(files, "the run wrote an account file")
    for name, body in files.items():
        case.assertNotIn(b"defaultEngine", body, name)
    case.assertNotIn("default engine: off", p.stdout + p.stderr)


class FlagCase(ModelListCheckout, FullBase):
    def test_i1065_the_help_lists_the_engine_flag(self) -> None:
        p = self.run_setup("--help")
        self.assertEqual(p.returncode, 0, self.out(p))
        flat = " ".join(p.stdout.split())
        self.assertIn("--default-engine NAME", flat)

    def test_i1065_the_engines_setup_offers_are_the_engines_the_release_deploys(self) -> None:
        # The rule the CDK reader applies (infra/lib/config.ts, `RUN_ENGINE_SET`; its own tests are infra/test/default-engine.test.ts).
        text = (REPO / "infra" / "lib" / "config.ts").read_text()
        deployed = json.loads(re.search(r"export const RUN_ENGINE_SET = (\[[^\]]*\])", text).group(1))
        script = (REPO / "setup.sh").read_text()
        offered = re.search(r'^SETUP_ENGINES="([^"]*)"', script, re.M).group(1).split()
        self.assertEqual(offered, deployed)

    def test_i1065_an_engine_goes_into_the_account_file_in_lowercase(self) -> None:
        for given in ("opencode", "OpenCode"):
            with self.subTest(given=given):
                p = self.run_full(*self.ARGS, "--keep-runner", "--default-engine", given)
                self.assertEqual(p.returncode, 0, self.out(p))
                want = with_fields(defaultEngine="opencode")
                self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_the_engine_and_the_model_go_in_together_and_the_equals_form_works(self) -> None:
        p = self.run_full(*self.ARGS, "--keep-runner", "--default-model", "opus", "--default-engine=cline")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_fields(defaultModel=OPUS, defaultEngine="cline")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_without_the_engine_flag_or_with_off_the_account_file_is_the_golden_file(self) -> None:
        # The off subtest runs first, on a fresh stand-in world, so its run writes its own account file: a second run on the world the first
        # one deployed writes none, and a broken off path would pass there.
        for extra in (("--default-engine", "off"), ()):
            with self.subTest(extra=extra):
                p = self.run_full(*self.ARGS, "--keep-runner", *extra)
                self.assertEqual(p.returncode, 0, self.out(p))
                want = golden_accounts("us-east-1")
                self.assertEqual(self.s3_bytes(key_of(want)), want)
                self.assertNotIn(b"defaultEngine", want)
                assert_no_engine_written(self, p)

    def test_i1065_the_plan_names_the_default_engine_only_when_the_stage_has_one(self) -> None:
        p = self.run_full(*self.ARGS, "--default-engine", "opencode", "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        plan = " ".join(p.stdout.split())
        self.assertIn("default engine: opencode", plan)
        self.assertIn("names no engine", plan)
        q = self.run_full(*self.ARGS, "--dry-run")
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertNotIn("default engine:", q.stdout)


class RefusalCase(ModelListCheckout, FullBase):
    def usage(self, *args: str):
        p = self.run_full("--full", "--profile", "work", "--region", "us-east-1", "--yes", "--acknowledge-costs", *args)
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertEqual(self.calls(), [], "a usage error comes before any AWS call")
        return p

    def test_i1065_a_value_that_is_no_engine_is_a_usage_error_that_names_the_choices(self) -> None:
        for bad in ("no-such-engine", "pi", "open code", "fake-acp", "cline opencode", "opencode off"):
            with self.subTest(value=bad):
                err = self.usage("--default-engine", bad).stderr
                self.assertIn("--default-engine", err)
                self.assertIn("cline", err)
                self.assertIn("opencode", err)

    def test_i1065_an_engine_value_is_required(self) -> None:
        self.assertIn("--default-engine needs a value", self.usage("--default-engine").stderr)
        self.assertIn("--default-engine has an empty value", self.usage("--default-engine", "").stderr)

    def test_i1065_status_doctor_and_teardown_refuse_the_engine_flag_before_any_aws_call(self) -> None:
        for command in ("--status", "--doctor", "--teardown"):
            with self.subTest(command=command):
                p = self.run_setup(command, "--default-engine", "opencode", "--profile", "work", "--region", "us-east-1")
                self.assertEqual(p.returncode, 2, self.out(p))
                self.assertIn(f"{command} does not take --default-engine", p.stderr)
                self.assertEqual(self.calls(), [], "a usage error comes before any AWS call")

    def test_i1065_the_engine_flag_belongs_to_the_full_setup(self) -> None:
        art = self.make_artifact()
        p = self.run_setup("--client-only", "--from", str(art), "--default-engine", "opencode", "--yes", "--profile", "work", "--region", "us-east-1")
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertIn("--client-only does not take --default-engine", p.stderr)


class UpdateCase(ModelListCheckout, StateBase):
    UPDATE = ("--update", "--profile", "work", "--region", "us-east-1", "--yes", "--keep-runner")

    def deployed_with(self, output: str | None) -> None:
        self.assertEqual(self.run_full(*self.ARGS, "--keep-runner").returncode, 0)
        if output is not None:
            w = self.open_world()
            w.w["stacks"]["hamh-direct-control"]["outputs"]["DefaultEngine"] = output
            w.save()
        self.commit_more()

    def test_i1065_an_update_keeps_the_default_engine_the_stage_has(self) -> None:
        self.deployed_with("opencode")
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_fields(defaultEngine="opencode")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_an_update_with_the_engine_flag_replaces_it(self) -> None:
        self.deployed_with("opencode")
        p = self.run_full(*self.UPDATE, "--default-engine", "cline")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_fields(defaultEngine="cline")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_an_update_with_engine_off_removes_it(self) -> None:
        self.deployed_with("opencode")
        p = self.run_full(*self.UPDATE, "--default-engine", "off")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = golden_accounts("us-east-1")
        self.assertEqual(self.s3_bytes(key_of(want)), want)
        assert_no_engine_written(self, p)

    def test_i1065_an_update_of_a_stage_without_the_engine_output_writes_no_field(self) -> None:
        self.deployed_with(None)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        want = golden_accounts("us-east-1")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_an_update_whose_kept_engine_this_release_does_not_deploy_stops_before_the_deploy(self) -> None:
        self.deployed_with("retired-engine")
        p = self.run_full(*self.UPDATE)
        self.assertNotEqual(p.returncode, 0, self.out(p))
        self.assertIn("retired-engine", p.stderr + p.stdout)
        self.assertIn("--default-engine", p.stderr + p.stdout)

    def test_b1062_an_update_whose_kept_engine_is_two_engine_words_stops_before_the_deploy(self) -> None:
        # Point 8: the stage's value is one whole engine id. Two ids of this release in one value are no engine, so the update stops before the
        # deploy as it does for a retired engine, and no account file names the value.
        self.deployed_with("cline opencode")
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 1, self.out(p))
        self.assertIn("the stage's default engine cline opencode is not an engine this release deploys", p.stderr + p.stdout)
        self.assertNotIn(b"cline opencode", b"".join(account_files(self).values()))


class EngineKnownCase(ModelListCheckout, FullBase):
    """`pf_engine_known` of preflight.sh alone: one whole engine id of SETUP_ENGINES, exactly as it is written, and nothing else."""

    def known(self, value: str) -> int:
        # The value is an argument of the driver, never part of its text.
        driver = '. scripts/setup/names.sh; . scripts/setup/lib.sh; . scripts/setup/preflight.sh; SETUP_ENGINES="cline opencode"; pf_engine_known "$1"'
        p = subprocess.run([BASH, "-c", driver, "driver", value], capture_output=True, text=True, env=self.env(), cwd=str(self.repo),  # nosec B603: bash with an argument list, the value is an argument and never part of the script; B607: bash as the scripts under test use it  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
                           timeout=limit(60), stdin=subprocess.DEVNULL)
        self.assertEqual(p.stderr, "", value)
        return p.returncode

    def test_b1062_each_engine_this_release_deploys_is_known(self) -> None:
        for value in ("cline", "opencode"):
            with self.subTest(value=value):
                self.assertEqual(self.known(value), 0)

    def test_b1062_a_value_that_is_not_one_whole_engine_id_is_refused(self) -> None:
        for value in ("cline opencode", "opencode cline", "cline cline", " cline", "cline ", "Cline", "OPENCODE", "open", "code", "clin", "",
                      "*", "cline*", "off", "retired-engine"):
            with self.subTest(value=value):
                self.assertEqual(self.known(value), 1)


if __name__ == "__main__":
    unittest.main()
