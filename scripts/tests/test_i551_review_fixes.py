"""Issue 551, the fixes after the review of the preflight's readiness checks.

- A Bedrock read of the default model that answers `ValidationException` (the answer Bedrock may give for an id the Region does not have) is a model the
  Region does not offer (`FAIL MODEL_NOT_OFFERED`), for the two Bedrock reads only; the same code from IAM, SSM or STS stays `AWS_ERROR`.
- `DEFAULT_MODEL` checks the model of the stage's default engine: for an entry whose `defaultEngine` is `opencode` that is its `opencodeDefaultModel`, else
  OpenCode's catalog default, as infra/lib/config.ts and control-api take them.
- The selected entry is read again from the account file by its profile, account, Region and role, never as the first entry of its profile.

No test reaches AWS, Docker or another host: the stand-ins and placeholder accounts of test_i551_preflight and accounts_fixture.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts" / "lib"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

import accounts_fixture  # noqa: E402
import aws_target  # noqa: E402
import deploy_preflight as preflight  # noqa: E402
import test_i551_preflight as base  # noqa: E402

CLINE_DEFAULT = "global.sample.cline-default"
OPENCODE_DEFAULT = "global.sample.opencode-default"
OPENCODE_OTHER = "us.sample.opencode-other"
CLINE_ONLY = "us.sample.cline-only"
TWO_ENGINE_CATALOG = {"schemaVersion": 1, "models": [
    {"id": CLINE_DEFAULT, "default": True, "smokeRecordId": "smoke-a"},
    {"id": CLINE_ONLY, "smokeRecordId": "smoke-b"},
    {"id": OPENCODE_DEFAULT, "engine": "opencode", "default": True, "smokeRecordId": "smoke-c"},
    {"id": OPENCODE_OTHER, "engine": "opencode", "smokeRecordId": "smoke-d"},
    {"id": "us.sample.opencode-pending", "engine": "opencode"},
]}


class TheBedrockValidationAnswer(base.MainCase):
    def test_d551wfix_a_validation_answer_of_bedrock_is_a_model_not_offered(self) -> None:
        bare = "sample.bare-model-v1:0"
        catalog = self.tmp / "bare-models.json"
        catalog.write_text(json.dumps({"schemaVersion": 1, "models": [
            {"id": base.PROFILE_DEFAULT, "default": True, "smokeRecordId": "smoke-p"},
            {"id": bare, "smokeRecordId": "smoke-b"},
        ]}), encoding="utf-8")
        cases = ((base.PROFILE_DEFAULT, "get-inference-profile", None), (bare, "get-foundation-model", {"defaultModel": bare}))
        for model, operation, entry in cases:
            with self.subTest(operation=operation), mock.patch.object(preflight, "MODELS_FILE", catalog):
                answers = {**base.good_answers(model), ("bedrock", operation): base.aws_error("ValidationException")}
                rc, lines, err, calls = self.run_main(answers, entry=entry)
                self.assertEqual(rc, 1, lines)
                self.assert_check(lines, "DEFAULT_MODEL", "FAIL", "MODEL_NOT_OFFERED")
                self.assertIn(["bedrock", operation], self.pairs(calls))
                self.assertNotIn(base.TAIL, "\n".join(lines) + err)

    def test_d551wfix_a_validation_answer_of_another_service_stays_an_aws_error(self) -> None:
        for pair, check in ((("iam", "get-role"), "ADMIN_ROLE"), (("ssm", "get-parameter"), "CDK_BOOTSTRAP")):
            with self.subTest(check=check):
                rc, lines, _, _ = self.run_main({**base.good_answers(), pair: base.aws_error("ValidationException")})
                self.assertEqual(rc, 1)
                self.assert_check(lines, check, "UNKNOWN", "AWS_ERROR")
        context = preflight.Context(stage="direct", region="us-east-1", profile="test-profile", expected_account=base.ACCOUNT,
                                    expected_azs=(("us-east-1a", "use1-az1"),), wanted_cidr="10.50.0.0/16",
                                    owned_tags=(("project", "hyperscale-agent-meta-harness"), ("stage", "direct")))
        reader = preflight.AwsReader(context, preflight.register(context, preflight.COMMON_READS, preflight.COMMON_CHECKS),
                                     aws_bin="aws", parent_environment={})
        with mock.patch.object(preflight.subprocess, "run", return_value=base.aws_error("ValidationException")):
            self.assertEqual(reader.read("caller-identity").reason_code, "AWS_ERROR")


class TheDefaultEngine(base.MainCase):
    def setUp(self) -> None:
        super().setUp()
        catalog = self.tmp / "two-engine-models.json"
        catalog.write_text(json.dumps(TWO_ENGINE_CATALOG), encoding="utf-8")
        patcher = mock.patch.object(preflight, "MODELS_FILE", catalog)
        patcher.start()
        self.addCleanup(patcher.stop)

    def model_reads(self, calls: list[dict]) -> list[list[str]]:
        return [p for p in self.pairs(calls, 4) if p[0] == "bedrock"]

    def test_d551wfix_an_opencode_stage_checks_the_opencode_default_model(self) -> None:
        cases = (
            ({"defaultEngine": "opencode", "opencodeDefaultModel": OPENCODE_OTHER, "defaultModel": CLINE_ONLY}, OPENCODE_OTHER),
            ({"defaultEngine": "opencode", "defaultModel": CLINE_ONLY}, OPENCODE_DEFAULT),
            ({"defaultEngine": "cline", "opencodeDefaultModel": OPENCODE_OTHER}, CLINE_DEFAULT),
            ({"opencodeDefaultModel": OPENCODE_OTHER}, CLINE_DEFAULT),
        )
        for entry, model in cases:
            with self.subTest(entry=entry):
                rc, lines, err, calls = self.run_main(base.good_answers(model), entry=entry)
                self.assertEqual(rc, 0, "\n".join(lines) + err)
                self.assert_check(lines, "DEFAULT_MODEL", "PASS", "MODEL_OFFERED")
                self.assertEqual(self.model_reads(calls), [["bedrock", "get-inference-profile", "--inference-profile-identifier", model]])

    def test_d551wfix_an_opencode_model_off_its_list_fails_without_a_read(self) -> None:
        for named in (CLINE_ONLY, "us.sample.opencode-pending"):
            with self.subTest(named=named):
                rc, lines, _, calls = self.run_main(base.good_answers(), entry={"defaultEngine": "opencode", "opencodeDefaultModel": named})
                self.assertEqual(rc, 1)
                self.assert_check(lines, "DEFAULT_MODEL", "FAIL", "MODEL_NOT_LISTED")
                self.assertEqual(self.model_reads(calls), [])


    def test_d551wfix_an_off_list_id_of_the_other_engine_fails_as_the_cdk_app_refuses_it(self) -> None:
        # infra/lib/config.ts refuses at synth a `defaultModel` off the list of the default engine's rows and an `opencodeDefaultModel` off
        # OpenCode's, whatever the stage's default engine is; the preflight checks the id of the other engine against its own list too.
        cases = (
            ({"defaultEngine": "opencode", "opencodeDefaultModel": OPENCODE_OTHER, "defaultModel": OPENCODE_OTHER}, "defaultModel"),
            ({"defaultEngine": "opencode", "defaultModel": "us.sample.nowhere"}, "defaultModel"),
            ({"defaultEngine": "cline", "opencodeDefaultModel": CLINE_ONLY}, "opencodeDefaultModel"),
            ({"opencodeDefaultModel": "us.sample.opencode-pending"}, "opencodeDefaultModel"),
        )
        for entry, member in cases:
            with self.subTest(entry=entry):
                rc, lines, err, calls = self.run_main(base.good_answers(OPENCODE_OTHER), entry=entry)
                self.assertEqual(rc, 1, "\n".join(lines) + err)
                self.assert_check(lines, "DEFAULT_MODEL", "FAIL", "MODEL_NOT_LISTED")
                self.assertEqual(self.model_reads(calls), [], "an id the CDK app refuses gets no read")

class TheSelectedEntry(unittest.TestCase):
    def test_d551wfix_the_entry_read_again_is_the_selected_one_not_the_first_of_its_profile(self) -> None:
        with tempfile.TemporaryDirectory(prefix="d551wfix-entry-", dir=os.environ.get("TMPDIR")) as raw:
            first = accounts_fixture.entry(dict(accounts_fixture.HISTORY, profile=accounts_fixture.ACTIVE["profile"]), defaultModel="sample.first-entry")
            chosen = accounts_fixture.entry(accounts_fixture.ACTIVE, defaultModel="sample.chosen-entry")
            path = accounts_fixture.write_accounts(raw, entries=[first, chosen])
            target = aws_target.Target(account=chosen["account"], region=chosen["region"], profile=chosen["profile"], role=chosen["role"],
                                       azs=chosen["azs"], az_ids=chosen["azIds"], invocation_logging=chosen["invocationLogging"])
            found = preflight._entry_of({"HAMH_ACCOUNTS_FILE": str(path)}, target).get("defaultModel")
        self.assertEqual(found, "sample.chosen-entry")

    def test_d551wfix_each_of_region_and_role_tells_the_selected_entry_apart(self) -> None:
        chosen = accounts_fixture.entry(accounts_fixture.ACTIVE, defaultModel="sample.chosen-entry")
        others = (dict(chosen, region="us-west-2", defaultModel="sample.other-region"), dict(chosen, role="test", defaultModel="sample.other-role"))
        target = aws_target.Target(account=chosen["account"], region=chosen["region"], profile=chosen["profile"], role=chosen["role"],
                                   azs=chosen["azs"], az_ids=chosen["azIds"], invocation_logging=chosen["invocationLogging"])
        for other in others:
            with self.subTest(other=other["defaultModel"]), tempfile.TemporaryDirectory(prefix="d551wfix-entry-", dir=os.environ.get("TMPDIR")) as raw:
                path = Path(raw) / "accounts.json"
                path.write_text(json.dumps(accounts_fixture.document([other, chosen])), encoding="utf-8")
                self.assertEqual(preflight._entry_of({"HAMH_ACCOUNTS_FILE": str(path)}, target).get("defaultModel"), "sample.chosen-entry")


class TheEngineOfARow(unittest.TestCase):
    def test_d551wfix_a_row_with_an_explicit_null_engine_is_no_row_of_the_default_engine(self) -> None:
        # infra/lib/config.ts selectableDefaultModels takes `m.engine === undefined`, so a row whose engine is null belongs to neither list.
        with tempfile.TemporaryDirectory(prefix="d551wfix-null-", dir=os.environ.get("TMPDIR")) as raw:
            path = Path(raw) / "models.json"
            path.write_text(json.dumps({"schemaVersion": 1, "models": [
                {"id": "global.sample.null-engine", "engine": None, "default": True, "smokeRecordId": "smoke-n"},
                {"id": CLINE_DEFAULT, "default": True, "smokeRecordId": "smoke-a"},
            ]}), encoding="utf-8")
            self.assertEqual(preflight.default_model_of(None, path), (CLINE_DEFAULT, ""))
            self.assertEqual(preflight.default_model_of("global.sample.null-engine", path), (None, "MODEL_NOT_LISTED"))


if __name__ == "__main__":
    unittest.main()

