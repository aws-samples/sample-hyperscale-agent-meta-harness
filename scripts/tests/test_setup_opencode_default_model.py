"""`setup.sh --opencode-default-model`: the stage's own default model for OpenCode.

A run on OpenCode uses the stage's OpenCode default model when the user picks none (no `--model`, `HAMH_MODEL` or `default_model`). `--opencode-default-model ID|ALIAS`
of the full setup and of `--update` writes the `id` into the account file it generates (the optional `opencodeDefaultModel` of the entry; infra/lib/config.ts reads
it, the CDK app hands it to the control-api function as `HAMH_OPENCODE_DEFAULT_MODEL`). The value is the id or the short name of a selectable model of OpenCode in
engine/catalog/models.json; `off` leaves the field out, so OpenCode keeps its own default. `--default-model` stays the default model of the default engine. The cases
run the real `setup.sh` and `scripts/setup/*.sh` against the stand-in AWS CLI of setup_fake_aws.py:

- the account file carries `opencodeDefaultModel` only when the flag names a model, so the golden file of a default setup is what it was;
- a value that is no OpenCode model (a model of the default engine alone included), an empty value and the flag with `--client-only`, `--status`, `--doctor` or
  `--teardown` are usage errors before any AWS call;
- an update keeps the OpenCode default model the stage has (the output `OpenCodeDefaultModel` of the control stack) unless the flag names another, and `off` removes it.
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess  # nosec B404: the case starts bash with an argument list, never a shell string
import tempfile
import unittest
from pathlib import Path

from setup_full_support import FullBase, golden_accounts
from setup_waits import limit
from test_setup_default_model import ModelListCheckout
from test_setup_full_state import StateBase
from test_setup_script import BASH, REPO

SETUP = REPO / "scripts" / "setup"

SOL = "us.openai.gpt-6.1-sol"
GLM = "us.zai.glm-5.3"  # a model of the default engine that OpenCode's list does not carry
OPUS = "us.anthropic.claude-opus-5-5"
MARK = '      "invocationLogging": "read-only"\n'


def with_fields(**fields: str) -> bytes:
    """The golden account file of a default setup with the members the flags give, in the order the generator writes them."""
    text = golden_accounts("us-east-1").decode()
    assert MARK in text
    tail = '      "invocationLogging": "read-only"'
    for key in ("defaultModel", "defaultEngine", "opencodeDefaultModel"):
        if key in fields:
            tail += f',\n      "{key}": {json.dumps(fields[key])}'
    return text.replace(MARK, tail + "\n", 1).encode()


def key_of(body: bytes) -> str:
    return f"config/accounts-{hashlib.sha256(body).hexdigest()[:12]}.json"


class FlagCase(ModelListCheckout, FullBase):
    def test_b1062_the_help_lists_the_flag(self) -> None:
        p = self.run_setup("--help")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("--opencode-default-model ID|ALIAS", " ".join(p.stdout.split()))

    def test_b1062_an_alias_goes_into_the_account_file_as_the_models_id(self) -> None:
        for value in ("sol-6.1", "SOL-6.1", SOL):
            with self.subTest(value=value):
                p = self.run_full(*self.ARGS, "--keep-runner", "--opencode-default-model", value)
                self.assertEqual(p.returncode, 0, self.out(p))
                want = with_fields(opencodeDefaultModel=SOL)
                self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_b1062_the_id_written_is_a_selectable_model_of_opencode(self) -> None:
        # The rule the CDK reader applies (infra/lib/config.ts; its own tests are infra/test/opencode-default-model.test.ts), read here from the list.
        models = json.loads((REPO / "engine" / "catalog" / "models.json").read_text())
        ids = [m["id"] for m in models["models"] if m.get("engine") == "opencode" and m.get("smokeRecordId")]
        self.assertIn(SOL, ids)
        self.assertNotIn(GLM, ids)

    def test_b1062_the_two_default_models_go_in_together_and_the_equals_form_works(self) -> None:
        p = self.run_full(*self.ARGS, "--keep-runner", "--default-model", "glm", f"--opencode-default-model={SOL}")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_fields(defaultModel=GLM, opencodeDefaultModel=SOL)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_b1062_without_the_flag_or_with_off_the_account_file_is_the_golden_file(self) -> None:
        for extra in (("--opencode-default-model", "off"), ()):
            with self.subTest(extra=extra):
                p = self.run_full(*self.ARGS, "--keep-runner", *extra)
                self.assertEqual(p.returncode, 0, self.out(p))
                want = golden_accounts("us-east-1")
                self.assertEqual(self.s3_bytes(key_of(want)), want)
                self.assertNotIn(b"opencodeDefaultModel", want)

    def test_b1062_the_plan_names_the_opencode_default_model_only_when_the_stage_has_one(self) -> None:
        p = self.run_full(*self.ARGS, "--opencode-default-model", "sol-6.1", "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        plan = " ".join(p.stdout.split())
        self.assertIn(f"OpenCode default model: {SOL}", plan)
        q = self.run_full(*self.ARGS, "--dry-run")
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertNotIn("OpenCode default model:", q.stdout)

    # As for --default-model (m7 of issue 1065): an OpenCode default whose OpenCode row needs provider data sharing is refused at a start with sharing off,
    # so the plan says so; it says nothing of it for a model that does not need it.
    def test_b1062_the_plan_says_when_the_opencode_default_model_needs_provider_data_sharing(self) -> None:
        p = self.run_full(*self.ARGS, "--opencode-default-model", "fable", "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        plan = " ".join(p.stdout.split())
        self.assertIn("OpenCode default model: global.anthropic.claude-fable-5-2", plan)
        self.assertIn("It needs provider data sharing", plan)
        q = self.run_full(*self.ARGS, "--opencode-default-model", "sol-6.1", "--dry-run")
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertNotIn("provider data sharing", " ".join(q.stdout.split()))


class SharingFilterCase(unittest.TestCase):
    """`full_model_needs_sharing <id> [<engine>]` reads the row of the engine asked for: the same id in both engines' rows of a stand-in list,
    with `requiresProviderSharing` true in one engine's row and false in the other's, answers for that engine alone."""

    # Each id is in both engines' rows, the order of the rows differs, and the two engines disagree: a reader that takes the first row with the id
    # answers one of the two engines wrong for each id.
    MODELS = {
        "models": [
            {"id": "us.example.both-a", "alias": "a", "requiresProviderSharing": True},
            {"id": "us.example.both-b", "alias": "b", "requiresProviderSharing": False},
            {"id": "us.example.both-a", "alias": "a", "engine": "opencode", "requiresProviderSharing": False},
            {"id": "us.example.both-b", "alias": "b", "engine": "opencode", "requiresProviderSharing": True},
            {"id": "us.example.cline-only", "alias": "c", "requiresProviderSharing": True},
        ]
    }

    def answer(self, *args: str) -> int:
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "engine" / "catalog").mkdir(parents=True)
            (Path(tmp) / "engine" / "catalog" / "models.json").write_text(json.dumps(self.MODELS, indent=2))
            # The helpers' folder and the stand-in checkout come in as $1 and $2, the words of the call as the rest: no value is part of the script.
            script = ('setup=$1; SELF_DIR=$2; shift 2; . "$setup/json.sh"; . "$setup/client.sh"; . "$setup/full.sh"; '
                      'full_model_needs_sharing "$@"; echo "answer=$?"')
            argv = [BASH, "-c", script, "sharing-case", str(SETUP), tmp, *args]
            p = subprocess.run(argv, capture_output=True, text=True, timeout=limit(30),  # nosec B603: argument list, no shell  # nosemgrep: dangerous-subprocess-use-audit -- an argument list, no shell
                               env={"PATH": os.environ["PATH"], "HOME": tmp, "TMPDIR": tmp})
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertRegex(p.stdout, r"answer=\d+\n\Z", p.stderr)
        return int(p.stdout.rsplit("answer=", 1)[1])

    def test_b1062_the_answer_follows_the_engine_asked_for(self) -> None:
        self.assertEqual(self.answer("us.example.both-a"), 0, "the default engine's row of a needs sharing")
        self.assertEqual(self.answer("us.example.both-a", "opencode"), 1, "OpenCode's row of a does not")
        self.assertEqual(self.answer("us.example.both-b"), 1, "the default engine's row of b does not")
        self.assertEqual(self.answer("us.example.both-b", "opencode"), 0, "OpenCode's row of b needs sharing")

    def test_b1062_an_engine_with_no_row_of_the_id_needs_none(self) -> None:
        self.assertEqual(self.answer("us.example.cline-only"), 0)
        self.assertEqual(self.answer("us.example.cline-only", "opencode"), 1)


class RefusalCase(ModelListCheckout, FullBase):
    def usage(self, *args: str):
        p = self.run_full("--full", "--profile", "work", "--region", "us-east-1", "--yes", "--acknowledge-costs", *args)
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertEqual(self.calls(), [], "a usage error comes before any AWS call")
        return p

    def test_b1062_a_value_that_is_no_opencode_model_is_a_usage_error_that_names_the_choices(self) -> None:
        for bad in ("no-such-model", GLM, "glm", "sol 6"):
            with self.subTest(value=bad):
                err = self.usage("--opencode-default-model", bad).stderr
                self.assertIn("--opencode-default-model", err)
        err = self.usage("--opencode-default-model", GLM).stderr
        self.assertIn(SOL, err)
        self.assertNotIn(f"({GLM})", err)

    def test_b1062_a_value_is_required(self) -> None:
        self.assertIn("--opencode-default-model needs a value", self.usage("--opencode-default-model").stderr)
        self.assertIn("--opencode-default-model has an empty value", self.usage("--opencode-default-model", "").stderr)

    def test_b1062_status_doctor_and_teardown_refuse_the_flag_before_any_aws_call(self) -> None:
        for command in ("--status", "--doctor", "--teardown"):
            with self.subTest(command=command):
                p = self.run_setup(command, "--opencode-default-model", "sol", "--profile", "work", "--region", "us-east-1")
                self.assertEqual(p.returncode, 2, self.out(p))
                self.assertIn(f"{command} does not take --opencode-default-model", p.stderr)
                self.assertEqual(self.calls(), [], "a usage error comes before any AWS call")

    def test_b1062_the_flag_belongs_to_the_full_setup(self) -> None:
        art = self.make_artifact()
        p = self.run_setup("--client-only", "--from", str(art), "--opencode-default-model", "sol", "--yes", "--profile", "work", "--region", "us-east-1")
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertIn("--client-only does not take --opencode-default-model", p.stderr)


class UpdateCase(ModelListCheckout, StateBase):
    UPDATE = ("--update", "--profile", "work", "--region", "us-east-1", "--yes", "--keep-runner")

    def deployed_with(self, output: str | None) -> None:
        self.assertEqual(self.run_full(*self.ARGS, "--keep-runner").returncode, 0)
        if output is not None:
            w = self.open_world()
            w.w["stacks"]["hamh-direct-control"]["outputs"]["OpenCodeDefaultModel"] = output
            w.save()
        self.commit_more()

    def test_b1062_an_update_keeps_the_opencode_default_model_the_stage_has(self) -> None:
        self.deployed_with(SOL)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_fields(opencodeDefaultModel=SOL)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_b1062_an_update_with_the_flag_replaces_it(self) -> None:
        self.deployed_with(SOL)
        p = self.run_full(*self.UPDATE, "--opencode-default-model", "opus")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_fields(opencodeDefaultModel=OPUS)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_b1062_an_update_with_off_removes_it(self) -> None:
        self.deployed_with(SOL)
        p = self.run_full(*self.UPDATE, "--opencode-default-model", "off")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = golden_accounts("us-east-1")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_b1062_an_update_of_a_stage_without_the_output_writes_no_field(self) -> None:
        self.deployed_with(None)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        want = golden_accounts("us-east-1")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_b1062_an_update_whose_kept_model_this_release_does_not_list_for_opencode_stops_before_the_deploy(self) -> None:
        self.deployed_with(GLM)
        p = self.run_full(*self.UPDATE)
        self.assertNotEqual(p.returncode, 0, self.out(p))
        self.assertIn(GLM, p.stderr + p.stdout)
        self.assertIn("--opencode-default-model", p.stderr + p.stdout)


if __name__ == "__main__":
    unittest.main()
