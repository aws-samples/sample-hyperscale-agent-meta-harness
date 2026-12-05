"""`setup.sh --default-model`: the stage's own default model (issue 1065).

A run uses the stage's default model when the user picks none (no `--model`, `HAMH_MODEL` or `default_model`). `--default-model ID|ALIAS` of the full setup and of
`--update` writes the `id` into the account file it generates (the optional `defaultModel` of the entry; infra/lib/config.ts reads it, the CDK app hands it to the
control-api function as `HAMH_DEFAULT_MODEL`). The value is the id or the short name of a selectable model of the default engine in engine/catalog/models.json;
`off` leaves the field out, so the stage serves the list's own default. The cases run the real `setup.sh` and `scripts/setup/*.sh` against the stand-in AWS CLI of
setup_fake_aws.py:

- the account file carries `defaultModel` only when the flag names a model, so the golden file of a default setup is what it was;
- a value that is no model of the list, an empty value and the flag with `--client-only` are usage errors before any AWS call;
- an update keeps the default model the stage has (the output `DefaultModel` of the control stack) unless the flag names another, and `off` removes it.
"""

from __future__ import annotations

import hashlib
import json
import shutil
import unittest

from setup_full_support import FullBase, golden_accounts
from test_setup_full_state import StateBase
from test_setup_script import REPO

OPUS = "us.anthropic.claude-opus-5-5"
SONNET = "global.anthropic.claude-sonnet-5-5"
MARK = '      "invocationLogging": "read-only"\n'


def with_model(model: str, region: str = "us-east-1") -> bytes:
    """The golden account file of a default setup with the `defaultModel` the flag gives."""
    text = golden_accounts(region).decode()
    assert MARK in text
    return text.replace(MARK, f'      "invocationLogging": "read-only",\n      "defaultModel": {json.dumps(model)}\n', 1).encode()


def key_of(body: bytes) -> str:
    return f"config/accounts-{hashlib.sha256(body).hexdigest()[:12]}.json"


class ModelListCheckout:
    """The stand-in checkout with the repository's model list, which `--default-model` reads as a clone of the repository holds it."""

    def make_checkout(self):
        repo = super().make_checkout()
        (repo / "engine" / "catalog").mkdir(parents=True, exist_ok=True)
        shutil.copy2(REPO / "engine" / "catalog" / "models.json", repo / "engine" / "catalog" / "models.json")
        self.git("add", "-A", cwd=repo)
        self.git("commit", "-q", "-m", "the model list", cwd=repo)
        return repo


class FlagCase(ModelListCheckout, FullBase):
    def test_i1065_the_help_lists_the_flag(self) -> None:
        p = self.run_setup("--help")
        self.assertEqual(p.returncode, 0, self.out(p))
        flat = " ".join(p.stdout.split())
        self.assertIn("--default-model ID|ALIAS", flat)

    def test_i1065_an_alias_goes_into_the_account_file_as_the_models_id(self) -> None:
        p = self.run_full(*self.ARGS, "--keep-runner", "--default-model", "opus")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_model(OPUS)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_an_id_and_the_equals_form_work(self) -> None:
        p = self.run_full(*self.ARGS, "--keep-runner", f"--default-model={OPUS}")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_model(OPUS)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_the_id_written_is_a_selectable_model_of_the_default_engine(self) -> None:
        # The rule the CDK reader applies (infra/lib/config.ts; its own tests are infra/test/default-model.test.ts), read here from the list.
        models = json.loads((REPO / "engine" / "catalog" / "models.json").read_text())
        ids = [m["id"] for m in models["models"] if "engine" not in m and m.get("smokeRecordId")]
        self.assertIn(OPUS, ids)
        body = json.loads(with_model(OPUS))
        self.assertEqual(body["accounts"][0]["defaultModel"], OPUS)

    def test_i1065_without_the_flag_or_with_off_the_account_file_is_the_golden_file(self) -> None:
        for extra in ((), ("--default-model", "off")):
            with self.subTest(extra=extra):
                p = self.run_full(*self.ARGS, "--keep-runner", *extra)
                self.assertEqual(p.returncode, 0, self.out(p))
                want = golden_accounts("us-east-1")
                self.assertEqual(self.s3_bytes(key_of(want)), want)
                self.assertNotIn(b"defaultModel", want)

    def test_i1065_the_plan_names_the_default_model_only_when_the_stage_has_one(self) -> None:
        p = self.run_full(*self.ARGS, "--default-model", "opus", "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"default model: {OPUS}", " ".join(p.stdout.split()))
        q = self.run_full(*self.ARGS, "--dry-run")
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertNotIn("default model:", q.stdout)

    # m7 of the check of issue 1065: a default model whose row needs provider data sharing (Claude Fable 5.2) is a stage default that a start with
    # sharing off cannot use; the plan says so, and says nothing of it for a model that does not need it.
    def test_i1065_m7_the_plan_says_when_the_default_model_needs_provider_data_sharing(self) -> None:
        p = self.run_full(*self.ARGS, "--default-model", "fable", "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))
        plan = " ".join(p.stdout.split())
        self.assertIn("default model: global.anthropic.claude-fable-5-2", plan)
        self.assertIn("It needs provider data sharing", plan)
        q = self.run_full(*self.ARGS, "--default-model", "opus", "--dry-run")
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertNotIn("provider data sharing", " ".join(q.stdout.split()))


class RefusalCase(ModelListCheckout, FullBase):
    def usage(self, *args: str):
        p = self.run_full("--full", "--profile", "work", "--region", "us-east-1", "--yes", "--acknowledge-costs", *args)
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertEqual(self.calls(), [], "a usage error comes before any AWS call")
        return p

    def test_i1065_a_value_that_is_no_model_of_the_list_is_a_usage_error_that_names_the_choices(self) -> None:
        for bad in ("no-such-model", "us.example.model-1", "opus 5", ""):
            with self.subTest(value=bad):
                err = self.usage("--default-model", bad).stderr
                self.assertIn("--default-model", err)
        err = self.usage("--default-model", "no-such-model").stderr
        self.assertIn(OPUS, err)

    # m3 of the check of issue 1065: the commands that deploy nothing refuse the flag before any AWS call.
    def test_i1065_m3_status_doctor_and_teardown_refuse_the_flag_before_any_aws_call(self) -> None:
        for command in ("--status", "--doctor", "--teardown"):
            with self.subTest(command=command):
                p = self.run_setup(command, "--default-model", "opus", "--profile", "work", "--region", "us-east-1")
                self.assertEqual(p.returncode, 2, self.out(p))
                self.assertIn(f"{command} does not take --default-model", p.stderr)
                self.assertEqual(self.calls(), [], "a usage error comes before any AWS call")

    def test_i1065_a_value_is_required(self) -> None:
        self.assertIn("--default-model needs a value", self.usage("--default-model").stderr)

    def test_i1065_the_flag_belongs_to_the_full_setup(self) -> None:
        art = self.make_artifact()
        p = self.run_setup("--client-only", "--from", str(art), "--default-model", "opus", "--yes", "--profile", "work", "--region", "us-east-1")
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertIn("--client-only does not take --default-model", p.stderr)


class UpdateCase(ModelListCheckout, StateBase):
    UPDATE = ("--update", "--profile", "work", "--region", "us-east-1", "--yes", "--keep-runner")

    def deployed_with(self, output: str | None) -> None:
        self.assertEqual(self.run_full(*self.ARGS, "--keep-runner").returncode, 0)
        if output is not None:
            w = self.open_world()
            w.w["stacks"]["hamh-direct-control"]["outputs"]["DefaultModel"] = output
            w.save()
        self.commit_more()

    def test_i1065_an_update_keeps_the_default_model_the_stage_has(self) -> None:
        self.deployed_with(OPUS)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_model(OPUS)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_an_update_with_the_flag_replaces_it(self) -> None:
        self.deployed_with(OPUS)
        p = self.run_full(*self.UPDATE, "--default-model", "sonnet")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = with_model(SONNET)
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_an_update_with_off_removes_it(self) -> None:
        self.deployed_with(OPUS)
        p = self.run_full(*self.UPDATE, "--default-model", "off")
        self.assertEqual(p.returncode, 0, self.out(p))
        want = golden_accounts("us-east-1")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_an_update_of_a_stage_without_the_output_writes_no_field(self) -> None:
        self.deployed_with(None)
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        want = golden_accounts("us-east-1")
        self.assertEqual(self.s3_bytes(key_of(want)), want)

    def test_i1065_an_update_whose_kept_model_this_release_does_not_list_stops_before_the_deploy(self) -> None:
        self.deployed_with("us.example.retired-model-1")
        p = self.run_full(*self.UPDATE)
        self.assertNotEqual(p.returncode, 0, self.out(p))
        self.assertIn("us.example.retired-model-1", p.stderr + p.stdout)
        self.assertIn("--default-model", p.stderr + p.stdout)


if __name__ == "__main__":
    unittest.main()
