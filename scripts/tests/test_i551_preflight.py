"""Issue 551: the readiness checks of scripts/deploy-preflight.sh beyond the caller, the zones and the VPC range.

After the three common checks and the Region check of issue 1424 the preflight checks, read-only and in this
order: the IAM role `Admin` the stage trusts when the account entry names no
`operator` (ADMIN_ROLE), the CDK bootstrap version against scripts/lib/bootstrap-min-version.txt (CDK_BOOTSTRAP), the stage's default model in the Region
(DEFAULT_MODEL), and a Docker daemon that answers `docker info` (DOCKER). Each check prints PASS, FAIL or UNKNOWN on stand-in answers; a failed caller check
stops every later check, Docker included; a call off the closed lists is refused before anything starts. No test reaches AWS, Docker or another host: the AWS
CLI and Docker are stand-ins (a patched subprocess.run, or stand-in programs for the script), and the accounts are the placeholders of accounts_fixture.
"""

from __future__ import annotations

import io
import json
import os
import shutil
import subprocess  # nosec B404: tests start the script under test with argument lists, never a shell
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts" / "lib"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

import accounts_fixture  # noqa: E402
import aws_target  # noqa: E402
import deploy_preflight as preflight  # noqa: E402

SCRIPT = REPO / "scripts" / "deploy-preflight.sh"
ACTIVE = accounts_fixture.ACTIVE
ACCOUNT = ACTIVE["account"]
MASKED = "********" + ACCOUNT[-4:]
MIN_BOOTSTRAP = int((REPO / "scripts" / "lib" / "bootstrap-min-version.txt").read_text(encoding="utf-8"))


def catalog_default(path: Path = REPO / "engine" / "catalog" / "models.json") -> str:
    """The catalog row with `default: true` among the rows of the default engine (no `engine`) with a smoke record, read here from the file, so a
    catalog that moves its default (engine/catalog/AGENTS.md) keeps these tests true."""
    rows = json.loads(path.read_text(encoding="utf-8"))["models"]
    found = [r["id"] for r in rows if "engine" not in r and r.get("default") is True and str(r.get("smokeRecordId") or "").strip()]
    if len(found) != 1:
        raise AssertionError(f"the catalog has {len(found)} default rows of the default engine")
    return found[0]


CATALOG_DEFAULT = catalog_default()
# A catalog of the test's own, for the cases that pin the inference-profile route of the default: the real catalog may move its default
# (engine/catalog/AGENTS.md), so every MainCase reads this one (its setUp patches deploy_preflight.MODELS_FILE); TheDeployCopies reads the real one.
PROFILE_DEFAULT = "global.sample.default-profile"
PROFILE_CATALOG = {"schemaVersion": 1, "models": [
    {"id": PROFILE_DEFAULT, "default": True, "smokeRecordId": "smoke-p"},
    {"id": "us.zai.glm-5.3", "smokeRecordId": "smoke-g"},
]}
BOOTSTRAP_PARAM = "/cdk-bootstrap/hnb659fds/version"
DOCKER = "docker-stand-in"
TAIL = "stand-in-tail-text"  # text of standard error or output that must never be printed


def completed(argv, returncode, stdout, stderr):
    """The answer a stand-in gives in place of subprocess.run: a result object, no process."""
    return subprocess.CompletedProcess(argv, returncode, stdout, stderr)  # nosemgrep: dangerous-subprocess-use-audit -- builds the result object of a stand-in; it starts no process


def aws_error(code: str) -> subprocess.CompletedProcess:
    """A failed AWS CLI call as the CLI writes it: exit 254 and `An error occurred (<code>) ...` on standard error."""
    return completed([], 254, "", f"\nAn error occurred ({code}) when calling the Operation operation: {TAIL}\n")


def good_answers(model: str = PROFILE_DEFAULT) -> dict:
    return {
        ("sts", "get-caller-identity"): {"Account": ACCOUNT, "Arn": f"arn:aws:sts::{ACCOUNT}:assumed-role/Admin/session"},
        ("ec2", "describe-availability-zones"): {"AvailabilityZones": [{"ZoneName": "us-east-1b", "ZoneId": "use1-az1"}]},
        ("ec2", "describe-vpcs"): {"Vpcs": []},
        ("iam", "get-role"): {"Role": {"RoleName": "Admin", "Arn": f"arn:aws:iam::{ACCOUNT}:role/Admin"}},
        ("ssm", "get-parameter"): {"Parameter": {"Name": BOOTSTRAP_PARAM, "Type": "String", "Value": str(MIN_BOOTSTRAP)}},
        ("bedrock", "get-inference-profile"): {"inferenceProfileId": model, "status": "ACTIVE", "type": "SYSTEM_DEFINED"},
        ("bedrock", "get-foundation-model"): {"modelDetails": {"modelId": model, "modelLifecycle": {"status": "ACTIVE"}}},
        ("docker", "info"): completed([], 0, "Server Version: stand-in\n", ""),
    }


class Stand:
    """A subprocess.run stand-in: it records each call and answers AWS calls by (service, operation) and the Docker call by (docker, info).
    An answer is a JSON document, a CompletedProcess or an exception; a call it has no answer for exits 97."""

    def __init__(self, answers: dict) -> None:
        self.answers = answers
        self.calls: list[dict] = []

    def __call__(self, argv, **kwargs):
        self.calls.append({"argv": list(argv), **kwargs})
        key = ("docker", "info") if argv[0] == DOCKER else tuple(argv[1:3])
        answer = self.answers.get(key)
        if answer is None:
            return completed(argv, 97, "", "unexpected call")
        if isinstance(answer, BaseException):
            raise answer
        if isinstance(answer, subprocess.CompletedProcess):
            return completed(argv, answer.returncode, answer.stdout, answer.stderr)
        return completed(argv, 0, json.dumps(answer), "")


def need(name: str):
    """The attribute `name` of deploy_preflight; its absence is an assertion failure that names it."""
    value = getattr(preflight, name, None)
    if value is None:
        raise AssertionError(f"deploy_preflight has no {name}")
    return value


class MainCase(unittest.TestCase):
    """The preflight through `main` with a placeholder accounts file and the stand-in."""

    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="i551-preflight-", dir=os.environ.get("TMPDIR")))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.use_profile_catalog()

    def use_profile_catalog(self) -> None:
        """Read PROFILE_CATALOG in place of engine/catalog/models.json (its default is an inference-profile id); setUp calls it for every case."""
        path = self.tmp / "profile-models.json"
        path.write_text(json.dumps(PROFILE_CATALOG), encoding="utf-8")
        patcher = mock.patch.object(preflight, "MODELS_FILE", path, create=True)
        patcher.start()
        self.addCleanup(patcher.stop)

    def run_main(self, answers: dict, entry: dict | None = None):
        path = accounts_fixture.write_accounts(self.tmp, entries=[accounts_fixture.entry(ACTIVE, **(entry or {}))])
        environ = {"HAMH_ACCOUNTS_FILE": str(path), "HAMH_AWS_PROFILE": ACTIVE["profile"], "DEPLOY_DOCKER_BIN": DOCKER,
                   "DOCKER_HOST": "unix:///stand-in/docker.sock", "HAMH_NO_DEPRECATION_NOTICES": "1"}
        stand = Stand(answers)
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.object(preflight.subprocess, "run", side_effect=stand), redirect_stdout(out), redirect_stderr(err):
            rc = preflight.main(["--stage", "direct"], environ=environ, aws_bin="aws")
        return rc, out.getvalue().splitlines(), err.getvalue(), stand.calls

    def assert_check(self, lines: list[str], check: str, state: str, reason: str) -> None:
        found = [ln for ln in lines if ln.startswith("DEPLOY-PREFLIGHT ") and ln.split()[2:3] == [check]]
        self.assertEqual(found, [f"DEPLOY-PREFLIGHT {state} {check} {reason}"], lines)

    @staticmethod
    def pairs(calls: list[dict], width: int = 2) -> list[list[str]]:
        return [c["argv"][1:1 + width] for c in calls if c["argv"][0] != DOCKER]



class TheReadinessChecks(MainCase):
    def test_i551_every_check_passes_and_reads_in_order(self) -> None:
        rc, lines, err, calls = self.run_main(good_answers(PROFILE_DEFAULT))
        self.assertEqual(rc, 0, "\n".join(lines) + err)
        self.assertEqual(lines, [
            f"DEPLOY-PREFLIGHT PASS CALLER_ACCOUNT ACCOUNT_MATCH account={MASKED}",
            "DEPLOY-PREFLIGHT PASS AZ_MAPPING AZ_MAPPING_MATCH",
            "DEPLOY-PREFLIGHT PASS VPC_OVERLAP VPC_CLEAR",
            "DEPLOY-PREFLIGHT PASS DEPLOY_REGION REGION_DEPLOYABLE",
            "DEPLOY-PREFLIGHT PASS ADMIN_ROLE ADMIN_ROLE_PRESENT",
            "DEPLOY-PREFLIGHT PASS CDK_BOOTSTRAP BOOTSTRAP_CURRENT",
            "DEPLOY-PREFLIGHT PASS DEFAULT_MODEL MODEL_OFFERED",
            "DEPLOY-PREFLIGHT PASS DOCKER DOCKER_ANSWERS",
            f"DEPLOY-PREFLIGHT READY stage=direct region=us-east-1 account={MASKED}",
        ])
        self.assertEqual([c["argv"] for c in calls], [
            ["aws", "sts", "get-caller-identity", "--region", "us-east-1", "--output", "json"],
            ["aws", "ec2", "describe-availability-zones", "--zone-names", "us-east-1b", "--region", "us-east-1", "--output", "json"],
            ["aws", "ec2", "describe-vpcs", "--region", "us-east-1", "--output", "json"],
            ["aws", "iam", "get-role", "--role-name", "Admin", "--region", "us-east-1", "--output", "json"],
            ["aws", "ssm", "get-parameter", "--name", BOOTSTRAP_PARAM, "--region", "us-east-1", "--output", "json"],
            ["aws", "bedrock", "get-inference-profile", "--inference-profile-identifier", PROFILE_DEFAULT, "--region", "us-east-1", "--output", "json"],
            [DOCKER, "info"],
        ])
        for call in calls:
            self.assertEqual(call["timeout"], 30)
            self.assertNotIn("shell", call)
        for call in calls[:-1]:
            self.assertEqual(call["env"]["AWS_PROFILE"], ACTIVE["profile"])
        # Docker gets the caller's environment (DOCKER_HOST names the daemon); none of its output is printed.
        self.assertEqual(calls[-1]["env"]["DOCKER_HOST"], "unix:///stand-in/docker.sock")
        self.assertNotIn("Server Version", "\n".join(lines) + err)
        self.assertNotIn(ACCOUNT, "\n".join(lines) + err)

    # ---- ADMIN_ROLE --------------------------------------------------------------------------------------------------------------------------------------
    def test_i551_admin_role_pass_fail_and_unknown(self) -> None:
        cases = (
            ({"Role": {"RoleName": "Admin"}}, "PASS", "ADMIN_ROLE_PRESENT"),
            (aws_error("NoSuchEntity"), "FAIL", "ADMIN_ROLE_MISSING"),
            (aws_error("AccessDenied"), "UNKNOWN", "ACCESS_DENIED"),
            (aws_error("ServiceFailure"), "UNKNOWN", "AWS_ERROR"),
            ({"Role": {"RoleName": "Other"}}, "UNKNOWN", "MALFORMED_RESPONSE"),
            (subprocess.TimeoutExpired(["aws"], 30), "UNKNOWN", "TIMEOUT"),
        )
        for answer, state, reason in cases:
            with self.subTest(reason=reason):
                rc, lines, err, _ = self.run_main({**good_answers(), ("iam", "get-role"): answer})
                self.assert_check(lines, "ADMIN_ROLE", state, reason)
                self.assertEqual(rc, 0 if state == "PASS" else 1)
                self.assertEqual(lines[-1].split()[1], "READY" if state == "PASS" else "NOT-READY")
                self.assertNotIn(TAIL, "\n".join(lines) + err)

    def test_i551_a_missing_admin_role_names_what_to_do(self) -> None:
        _, lines, err, _ = self.run_main({**good_answers(), ("iam", "get-role"): aws_error("NoSuchEntity")})
        self.assert_check(lines, "ADMIN_ROLE", "FAIL", "ADMIN_ROLE_MISSING")
        action = [ln for ln in err.splitlines() if "ADMIN_ROLE_MISSING" in ln]
        self.assertEqual(len(action), 1, err)
        self.assertIn("operator", action[0])
        self.assertIn("Admin", action[0])

    def test_i551_an_entry_with_an_operator_passes_without_the_iam_read(self) -> None:
        answers = {**good_answers(), ("sts", "get-caller-identity"): {
            "Account": ACCOUNT, "Arn": f"arn:aws:sts::{ACCOUNT}:assumed-role/StageOperator/session"}}
        rc, lines, err, calls = self.run_main(answers, entry={"operator": {"kind": "role", "name": "StageOperator"}})
        self.assertEqual(rc, 0, "\n".join(lines) + err)
        self.assert_check(lines, "ADMIN_ROLE", "PASS", "OPERATOR_NAMED")
        self.assertNotIn(["iam", "get-role"], self.pairs(calls))

    # ---- CDK_BOOTSTRAP -----------------------------------------------------------------------------------------------------------------------------------
    def test_i551_bootstrap_current_missing_old_and_unreadable(self) -> None:
        def version(value):
            return {"Parameter": {"Name": BOOTSTRAP_PARAM, "Type": "String", "Value": value}}
        cases = (
            (version(str(MIN_BOOTSTRAP)), "PASS", "BOOTSTRAP_CURRENT"),
            (version(str(MIN_BOOTSTRAP + 20)), "PASS", "BOOTSTRAP_CURRENT"),
            (aws_error("ParameterNotFound"), "PASS", "BOOTSTRAP_MISSING"),
            (version(str(MIN_BOOTSTRAP - 1)), "FAIL", "BOOTSTRAP_OUTDATED"),
            (version("six"), "UNKNOWN", "MALFORMED_RESPONSE"),
            (aws_error("AccessDeniedException"), "UNKNOWN", "ACCESS_DENIED"),
        )
        for answer, state, reason in cases:
            with self.subTest(reason=reason, value=answer["Parameter"]["Value"] if isinstance(answer, dict) else "error"):
                rc, lines, err, _ = self.run_main({**good_answers(), ("ssm", "get-parameter"): answer})
                self.assert_check(lines, "CDK_BOOTSTRAP", state, reason)
                self.assertEqual(rc, 0 if state == "PASS" else 1, "\n".join(lines) + err)


    # ---- DEFAULT_MODEL -----------------------------------------------------------------------------------------------------------------------------------
    def test_i551_the_catalog_default_model_offered_missing_and_inactive(self) -> None:
        cases = (
            ({"inferenceProfileId": PROFILE_DEFAULT, "status": "ACTIVE"}, "PASS", "MODEL_OFFERED"),
            (aws_error("ResourceNotFoundException"), "FAIL", "MODEL_NOT_OFFERED"),
            ({"inferenceProfileId": PROFILE_DEFAULT, "status": "RETIRED"}, "FAIL", "MODEL_NOT_ACTIVE"),
            ({"inferenceProfileId": "another.profile", "status": "ACTIVE"}, "UNKNOWN", "MALFORMED_RESPONSE"),
            (aws_error("AccessDeniedException"), "UNKNOWN", "ACCESS_DENIED"),
        )
        for answer, state, reason in cases:
            with self.subTest(reason=reason):
                rc, lines, err, calls = self.run_main({**good_answers(PROFILE_DEFAULT), ("bedrock", "get-inference-profile"): answer})
                self.assert_check(lines, "DEFAULT_MODEL", state, reason)
                self.assertEqual(rc, 0 if state == "PASS" else 1, "\n".join(lines) + err)
                self.assertIn(["bedrock", "get-inference-profile", "--inference-profile-identifier", PROFILE_DEFAULT], self.pairs(calls, 4))

    def test_i551_the_entry_default_model_is_the_one_read(self) -> None:
        model = "us.zai.glm-5.3"
        rc, lines, err, calls = self.run_main(good_answers(model), entry={"defaultModel": model})
        self.assertEqual(rc, 0, "\n".join(lines) + err)
        self.assert_check(lines, "DEFAULT_MODEL", "PASS", "MODEL_OFFERED")
        self.assertIn(["bedrock", "get-inference-profile", "--inference-profile-identifier", model], self.pairs(calls, 4))

    def test_i551_an_entry_default_model_off_the_catalog_fails_without_a_read(self) -> None:
        rc, lines, _, calls = self.run_main(good_answers(), entry={"defaultModel": "zai.glm-5"})
        self.assertEqual(rc, 1)
        self.assert_check(lines, "DEFAULT_MODEL", "FAIL", "MODEL_NOT_LISTED")
        self.assertNotIn("bedrock", [p[0] for p in self.pairs(calls)])

    def write_catalog(self) -> Path:
        path = self.tmp / "models.json"
        path.write_text(json.dumps({"schemaVersion": 1, "models": [
            {"id": "global.sample.default-model", "default": True, "smokeRecordId": "smoke-a"},
            {"id": "sample.bare-model-v1:0", "smokeRecordId": "smoke-b"},
            {"id": "aws-mantle/sample.mantle-model", "smokeRecordId": "smoke-c"},
            {"id": "us.sample.pending-model"},
            {"id": "global.sample.other-engine", "engine": "opencode", "default": True, "smokeRecordId": "smoke-d"},
        ]}), encoding="utf-8")
        return path

    def test_i551_a_bare_model_id_reads_the_foundation_model(self) -> None:
        model = "sample.bare-model-v1:0"
        catalog = self.write_catalog()
        cases = (
            ({"modelDetails": {"modelId": model, "modelLifecycle": {"status": "ACTIVE"}}}, "PASS", "MODEL_OFFERED"),
            ({"modelDetails": {"modelId": model, "modelLifecycle": {"status": "LEGACY"}}}, "FAIL", "MODEL_NOT_ACTIVE"),
            (aws_error("ResourceNotFoundException"), "FAIL", "MODEL_NOT_OFFERED"),
            ({"modelDetails": {}}, "UNKNOWN", "MALFORMED_RESPONSE"),
        )
        need("MODELS_FILE")
        for answer, state, reason in cases:
            with self.subTest(reason=reason), mock.patch.object(preflight, "MODELS_FILE", catalog):
                _, lines, _, calls = self.run_main({**good_answers(model), ("bedrock", "get-foundation-model"): answer},
                                                   entry={"defaultModel": model})
                self.assert_check(lines, "DEFAULT_MODEL", state, reason)
                self.assertIn(["bedrock", "get-foundation-model", "--model-identifier", model], self.pairs(calls, 4))
                self.assertNotIn(["bedrock", "get-inference-profile"], self.pairs(calls))

    def test_i551_a_model_of_another_route_is_unknown_never_pass(self) -> None:
        catalog = self.write_catalog()
        need("MODELS_FILE")
        with mock.patch.object(preflight, "MODELS_FILE", catalog):
            rc, lines, _, calls = self.run_main(good_answers(), entry={"defaultModel": "aws-mantle/sample.mantle-model"})
            self.assertEqual(rc, 1)
            self.assert_check(lines, "DEFAULT_MODEL", "UNKNOWN", "MODEL_ROUTE_UNCHECKED")
            self.assertNotIn("bedrock", [p[0] for p in self.pairs(calls)])
            # the catalog's own default of the default engine when the entry names none (a row of another engine is not it)
            rc, lines, _, calls = self.run_main(good_answers("global.sample.default-model"))
            self.assertEqual(rc, 0, lines)
            self.assertIn(["bedrock", "get-inference-profile", "--inference-profile-identifier", "global.sample.default-model"], self.pairs(calls, 4))
            # a row without a smoke record is no selectable default
            _, lines, _, _ = self.run_main(good_answers(), entry={"defaultModel": "us.sample.pending-model"})
            self.assert_check(lines, "DEFAULT_MODEL", "FAIL", "MODEL_NOT_LISTED")

    def test_i551_an_unreadable_catalog_is_unknown(self) -> None:
        need("MODELS_FILE")
        with mock.patch.object(preflight, "MODELS_FILE", self.tmp / "absent.json"):
            rc, lines, _, calls = self.run_main(good_answers())
        self.assertEqual(rc, 1)
        self.assert_check(lines, "DEFAULT_MODEL", "UNKNOWN", "CATALOG_UNREADABLE")
        self.assertNotIn("bedrock", [p[0] for p in self.pairs(calls)])


    # ---- DOCKER ------------------------------------------------------------------------------------------------------------------------------------------
    def test_i551_docker_pass_fail_and_unknown(self) -> None:
        cases = (
            (completed([], 0, "", ""), "PASS", "DOCKER_ANSWERS"),
            (FileNotFoundError(DOCKER), "FAIL", "DOCKER_MISSING"),
            (PermissionError(DOCKER), "FAIL", "DOCKER_MISSING"),
            (completed([], 1, "Client: stand-in", f"Cannot connect to the Docker daemon {TAIL}"), "FAIL", "DOCKER_NOT_ANSWERING"),
            (subprocess.TimeoutExpired([DOCKER, "info"], 30, output=TAIL), "UNKNOWN", "TIMEOUT"),
        )
        for answer, state, reason in cases:
            with self.subTest(reason=reason, answer=type(answer).__name__):
                rc, lines, err, calls = self.run_main({**good_answers(), ("docker", "info"): answer})
                self.assert_check(lines, "DOCKER", state, reason)
                self.assertEqual(rc, 0 if state == "PASS" else 1)
                self.assertEqual(calls[-1]["argv"], [DOCKER, "info"])
                self.assertNotIn(TAIL, "\n".join(lines) + err)

    # ---- the halt ----------------------------------------------------------------------------------------------------------------------------------------
    def test_i551_a_failed_caller_check_stops_every_later_check_docker_included(self) -> None:
        for identity in ({"Account": accounts_fixture.TEST["account"]}, aws_error("ExpiredToken")):
            with self.subTest(identity="other account" if isinstance(identity, dict) else "error"):
                rc, lines, _, calls = self.run_main({**good_answers(), ("sts", "get-caller-identity"): identity})
                self.assertEqual(rc, 1)
                self.assertEqual(len(lines), 2, lines)
                self.assertEqual(lines[-1], "DEPLOY-PREFLIGHT NOT-READY stage=direct")
                self.assertEqual([c["argv"][1:3] for c in calls], [["sts", "get-caller-identity"]])


class TheDeployCopies(unittest.TestCase):
    """deploy_preflight.py cannot import deploy.py (deploy.py imports it), so its copies of the bootstrap parameter and minimum and of the default model
    rule are held to their sources here."""

    def test_i551_the_bootstrap_copies_match_the_deploy(self) -> None:
        import deploy  # noqa: E402: imported here, as test_deploy_direct.py imports it, because it loads the accounts file

        self.assertEqual(need("BOOTSTRAP_PARAM"), deploy.BOOTSTRAP_PARAM)
        self.assertEqual(need("read_min_bootstrap")(), deploy.read_min_bootstrap())
        self.assertEqual(preflight.read_min_bootstrap(), MIN_BOOTSTRAP)

    def test_i551_the_catalog_default_is_the_default_of_the_default_engine(self) -> None:
        default_model_of = need("default_model_of")
        self.assertEqual(default_model_of(None), (CATALOG_DEFAULT, ""))
        self.assertEqual(default_model_of("us.zai.glm-5.3"), ("us.zai.glm-5.3", ""))
        self.assertEqual(default_model_of("zai.glm-5"), (None, "MODEL_NOT_LISTED"))


class TheNotFoundAnswer(unittest.TestCase):
    """The reader maps an AWS not-found answer to a reason of its own, from the error code on standard error, and keeps standard error out of its result."""

    def test_i551_not_found_codes_map_to_not_found(self) -> None:
        context = preflight.Context(stage="direct", region="us-east-1", profile="test-profile", expected_account=ACCOUNT,
                                    expected_azs=(("us-east-1a", "use1-az1"),), wanted_cidr="10.50.0.0/16",
                                    owned_tags=(("project", "hyperscale-agent-meta-harness"), ("stage", "direct")))
        registration = preflight.register(context, preflight.COMMON_READS, preflight.COMMON_CHECKS)
        reader = preflight.AwsReader(context, registration, aws_bin="aws", parent_environment={})
        for code, reason in (("NoSuchEntity", "NOT_FOUND"), ("ParameterNotFound", "NOT_FOUND"), ("ResourceNotFoundException", "NOT_FOUND"),
                             ("AccessDenied", "ACCESS_DENIED"), ("ThrottlingException", "AWS_ERROR")):
            with self.subTest(code=code), mock.patch.object(preflight.subprocess, "run", return_value=aws_error(code)):
                result = reader.read("caller-identity")
                self.assertEqual((result.state, result.reason_code), ("UNKNOWN", reason))
                self.assertNotIn(TAIL, repr(result))
        # a not-found word outside the CLI's error form is no not-found answer
        loose = completed([], 254, "", f"NoSuchEntity {TAIL}")
        with mock.patch.object(preflight.subprocess, "run", return_value=loose):
            self.assertEqual(reader.read("caller-identity").reason_code, "AWS_ERROR")



class TheClosedLists(unittest.TestCase):
    """Every new AWS read joins the closed read policy with exact arguments, the Docker command has a closed list of its own, and anything else is
    refused before a launch."""

    def context(self, **over) -> preflight.Context:
        base = dict(stage="direct", region="us-east-1", profile="test-profile", expected_account=ACCOUNT,
                    expected_azs=(("us-east-1a", "use1-az1"),), wanted_cidr="10.50.0.0/16",
                    owned_tags=(("project", "hyperscale-agent-meta-harness"), ("stage", "direct")))
        need("readiness_reads")
        base.update(over)
        return preflight.Context(**base)

    def test_i551_the_new_reads_are_listed_with_exact_arguments(self) -> None:
        context = self.context(default_model=PROFILE_DEFAULT)
        reads = preflight.readiness_reads(context)
        self.assertEqual([(r.service, r.operation, r.arguments(context)) for r in reads], [
            ("iam", "get-role", ("--role-name", "Admin")),
            ("ssm", "get-parameter", ("--name", BOOTSTRAP_PARAM)),
            ("bedrock", "get-inference-profile", ("--inference-profile-identifier", PROFILE_DEFAULT)),
        ])
        for pair in (("iam", "get-role"), ("ssm", "get-parameter"), ("bedrock", "get-inference-profile"), ("bedrock", "get-foundation-model")):
            self.assertIn(pair, preflight.SAFE_READS)
        registration = preflight.register(context, (*preflight.COMMON_READS, *reads),
                                          (*preflight.COMMON_CHECKS, *preflight.READINESS_CHECKS), local=preflight.LOCAL_COMMANDS)
        self.assertEqual([c.check_id for c in registration.checks],
                         ["CALLER_ACCOUNT", "AZ_MAPPING", "VPC_OVERLAP", "DEPLOY_REGION", "ADMIN_ROLE", "CDK_BOOTSTRAP", "DEFAULT_MODEL", "DOCKER"])
        bare = self.context(default_model="sample.bare-model-v1:0")
        self.assertEqual([(r.operation, r.arguments(bare)) for r in preflight.readiness_reads(bare)][-1:],
                         [("get-foundation-model", ("--model-identifier", "sample.bare-model-v1:0"))])
        # an id with no control-plane read, or none at all, adds no Bedrock read
        for model in ("aws-mantle/sample.mantle-model", None):
            other = self.context(default_model=model)
            self.assertEqual([r.service for r in preflight.readiness_reads(other)], ["iam", "ssm"])

    def test_i551_unlisted_and_writing_calls_are_refused_before_launch(self) -> None:
        context = self.context(default_model=PROFILE_DEFAULT)
        ReadSpec = preflight.ReadSpec
        refused = (
            ReadSpec("w1", "iam", "create-role", lambda _: ("--role-name", "Admin")),
            ReadSpec("w2", "ssm", "put-parameter", lambda _: ("--name", BOOTSTRAP_PARAM, "--value", "99")),
            ReadSpec("w3", "bedrock", "invoke-model", lambda _: ("--model-id", PROFILE_DEFAULT)),
            ReadSpec("w4", "iam", "get-role", lambda _: ("--role-name", "Other")),
            ReadSpec("w5", "iam", "get-role", lambda _: ("--role-name", "Admin", "--query", "Role.Arn")),
            ReadSpec("w6", "ssm", "get-parameter", lambda _: ("--name", "/another/parameter")),
            ReadSpec("w7", "ssm", "get-parameter", lambda _: ("--name", BOOTSTRAP_PARAM, "--with-decryption")),
            ReadSpec("w8", "bedrock", "get-inference-profile", lambda _: ("--inference-profile-identifier", "us.another.model")),
            ReadSpec("w9", "bedrock", "get-foundation-model", lambda _: ("--model-identifier", PROFILE_DEFAULT)),
            ReadSpec("w10", "iam", "list-roles", lambda _: ()),
        )
        with mock.patch.object(preflight.subprocess, "run") as run:
            for spec in refused:
                with self.subTest(read=spec.read_id), self.assertRaises(ValueError):
                    preflight.register(context, (spec,), ())
            # with an operator the stage does not trust the role Admin, so its read is not listed either
            operated = self.context(default_model=PROFILE_DEFAULT, operator=aws_target.Operator("role", "StageOperator"))
            with self.assertRaises(ValueError):
                preflight.register(operated, (ReadSpec("admin", "iam", "get-role", lambda _: ("--role-name", "Admin")),), ())
            self.assertNotIn("iam", [r.service for r in preflight.readiness_reads(operated)])
        run.assert_not_called()

    def test_i551_the_docker_command_has_its_own_closed_list(self) -> None:
        context = self.context(default_model=PROFILE_DEFAULT)
        LocalSpec = preflight.LocalSpec
        self.assertEqual([(s.read_id, s.program, s.arguments) for s in preflight.LOCAL_COMMANDS], [("docker-info", "docker", ("info",))])
        with mock.patch.object(preflight.subprocess, "run") as run:
            for spec in (LocalSpec("d1", "docker", ("run", "--rm", "sample")), LocalSpec("d2", "docker", ("info", "--format", "x")),
                         LocalSpec("d3", "docker", ()), LocalSpec("d4", "podman", ("info",)), LocalSpec("d5", "sh", ("-c", "docker info"))):
                with self.subTest(command=spec.read_id), self.assertRaises(ValueError):
                    preflight.register(context, (), (), local=(spec,))
            # the boundary checks the command again right before the call
            registration = preflight.register(context, (), (), local=preflight.LOCAL_COMMANDS)
            altered = preflight.Registration(registration.reads, registration.checks, registration.common_count,
                                             local=(LocalSpec("docker-info", "docker", ("run", "sample")),))
            reader = preflight.LocalReader(altered, docker_bin=DOCKER, parent_environment={})
            with self.assertRaises(ValueError):
                reader.read("docker-info")
            with self.assertRaises(KeyError):
                reader.read("missing")
        run.assert_not_called()



class TheScript(unittest.TestCase):
    """scripts/deploy-preflight.sh itself with a placeholder accounts file, a stand-in AWS CLI (DEPLOY_AWS_BIN) and a stand-in Docker (DEPLOY_DOCKER_BIN)."""

    FAKE_AWS = (
        "#!{python}\nimport json, os, sys\nargs = sys.argv[1:]\n"
        "answers = json.loads(os.environ['FAKE_AWS_ANSWERS'])\nkey = ' '.join(args[:2])\n"
        "if key not in answers:\n    sys.exit(97)\nsys.stdout.write(json.dumps(answers[key]))\n"
    )

    # The environment of the script leaves out the earlier variable prefix too: scripts/lib/aws_target.py and lib/python.sh still read the earlier
    # spellings until the end of their compatibility window, so one set on the host would change what the script selects.
    def run_script(self, tmp: Path, docker: str) -> subprocess.CompletedProcess:
        fake = tmp / "aws"
        fake.write_text(self.FAKE_AWS.format(python=sys.executable), encoding="utf-8")
        fake.chmod(0o755)
        answers = {" ".join(k): v for k, v in good_answers(CATALOG_DEFAULT).items() if k != ("docker", "info")}
        env = {k: v for k, v in os.environ.items() if not k.startswith(("AWS_", "DEPLOY_", "HAMH_", "CAH_", "DOCKER_"))}  # COMPAT-CAH: the earlier prefix
        env.update(HAMH_ACCOUNTS_FILE=str(accounts_fixture.write_accounts(tmp)), HAMH_AWS_PROFILE=ACTIVE["profile"], DEPLOY_AWS_BIN=str(fake),
                   DEPLOY_DOCKER_BIN=docker, FAKE_AWS_ANSWERS=json.dumps(answers), PYTHONDONTWRITEBYTECODE="1")
        return subprocess.run(["bash", str(SCRIPT), "--stage", "direct"], capture_output=True, text=True, env=env, timeout=120)  # nosec B603: the script under test with an argument list, no shell; B607: bash looked up on PATH, as the scripts under test do

    def test_i551_the_script_reports_a_missing_docker_and_a_daemon_that_does_not_answer(self) -> None:
        with tempfile.TemporaryDirectory(prefix="i551-script-", dir=os.environ.get("TMPDIR")) as raw:
            tmp = Path(raw)
            answering = tmp / "docker-answers"
            answering.write_text("#!/bin/sh\n[ \"$*\" = info ] || exit 98\necho 'Server Version: stand-in'\n", encoding="utf-8")
            silent = tmp / "docker-silent"
            silent.write_text("#!/bin/sh\necho 'Cannot connect to the Docker daemon' >&2\nexit 1\n", encoding="utf-8")
            for p in (answering, silent):
                p.chmod(0o755)
            cases = ((str(answering), 0, "DEPLOY-PREFLIGHT PASS DOCKER DOCKER_ANSWERS"),
                     (str(tmp / "no-such-docker"), 1, "DEPLOY-PREFLIGHT FAIL DOCKER DOCKER_MISSING"),
                     (str(silent), 1, "DEPLOY-PREFLIGHT FAIL DOCKER DOCKER_NOT_ANSWERING"))
            for docker, rc, line in cases:
                with self.subTest(docker=Path(docker).name):
                    proc = self.run_script(tmp, docker)
                    self.assertEqual(proc.returncode, rc, proc.stdout + proc.stderr)
                    self.assertIn(line, proc.stdout.splitlines())
                    self.assertNotIn("Cannot connect", proc.stdout + proc.stderr)
                    self.assertNotIn("Server Version", proc.stdout + proc.stderr)


if __name__ == "__main__":
    unittest.main()

