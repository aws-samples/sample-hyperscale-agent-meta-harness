"""Issue 1329, part c: setup's side of a run start that makes no Parameter Store call.

The stage's API service reads the deploy lock at a run start from the harness table item STAGE#deploy-lock / META (crates/control-api/src/stage_values.rs). Setup
keeps it equal to the lock parameter: every write of the parameter in scripts/setup/runner.sh and scripts/setup/full.sh goes through rn_lock_put, which reads the
parameter back and puts the item from SSM's answer (its text, the whole seconds of its LastModifiedDate in either form the AWS CLI prints, its version and its
token); every delete goes through rn_lock_delete, which deletes the item first, only while it holds this run's token (or, for a stale replacement, the text this
run judged stale). A take whose put fails gives the lock back and refuses before anything else happens; a table that does not exist yet is skipped.

The function-level cases run runner.sh in bash against the stand-in AWS CLI of setup_fake_aws.py, the flow cases run setup.sh from a stand-in checkout against the
same stand-in. Nothing here calls AWS.
"""

from __future__ import annotations

import json
import os
import subprocess  # nosec B404: the tests start bash with argument lists and a fixed script of this file on standard input
import tempfile
import unittest
from pathlib import Path

import setup_fake_aws as fake
from setup_waits import limit
from test_setup_b804_wait import RUNS, WaitBase, lock_lines
from test_setup_update_guard import UpdateBase

REPO = Path(__file__).resolve().parents[2]
LOCK = fake.LOCK_PARAM
TABLE = "hamh-direct-harness"
KEY = '{"PK":{"S":"STAGE#deploy-lock"},"SK":{"S":"META"}}'

PREFIX = """set -u
. scripts/setup/names.sh
. scripts/setup/lib.sh
. scripts/setup/json.sh
. scripts/setup/runner.sh
setup_gen_use current
STAGE=direct REGION=us-east-1 RUN_LOG=$LOG_FILE
"""


class ShellBase(unittest.TestCase):
    """runner.sh at function level, against the stand-in AWS CLI with a world of its own."""

    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="d1329c-setup-"))
        self.state = self.tmp / "state"
        self.state.mkdir()
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        fake.install(self.bin)
        self.scenario = self.tmp / "scenario.json"
        self.scenario.write_text("{}")
        self.log = self.tmp / "run.log"
        self.table(True)

    def world(self) -> fake.World:
        return fake.World(self.state, self.scenario)

    def table(self, present: bool) -> None:
        w = self.world()
        w.w.setdefault("tables", {})[TABLE] = present
        w.save()

    def set_scenario(self, **kw) -> None:
        doc = json.loads(self.scenario.read_text())
        doc.update(kw)
        self.scenario.write_text(json.dumps(doc))

    def sh(self, body: str, **env: str) -> str:
        e = {**os.environ, "PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE_AWS_STATE": str(self.state), "FAKE_AWS_SCENARIO": str(self.scenario),
             "LOG_FILE": str(self.log), "AWS_CLI_PROG": "aws", **env}
        p = subprocess.run(["bash", "-s"], input=PREFIX + body, capture_output=True, text=True, cwd=str(REPO), env=e, timeout=limit(120))  # nosec B603: argument list, a fixed script of this file on standard input; B607: bash on PATH as the setup tests use it
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        return p.stdout

    def item(self):
        return self.world().w.get("lock_items", {}).get(TABLE)

    def param(self):
        return self.world().w.get("params", {}).get(LOCK)

    def calls(self) -> list:
        p = self.state / "calls.jsonl"
        out = []
        for line in p.read_text().splitlines() if p.exists() else []:
            args = json.loads(line)["args"]
            out.append([a for i, a in enumerate(args) if a not in ("--region", "us-east-1") or (i and args[i - 1] not in ("--region",) and a != "--region")])
        return out

    def ops(self) -> list:
        return [" ".join(c[:2]) for c in self.calls()]

    def assert_copy(self, text: str) -> None:
        w = self.world().w
        item = self.item()
        self.assertIsNotNone(item, "the item is there")
        self.assertEqual(item["lockText"], {"S": text}, "the parameter's text exactly")
        self.assertEqual(item["ssmVersion"], {"N": str(w["param_versions"][LOCK])})
        self.assertEqual(item["writtenEpochS"], {"N": str(int(w["param_times"][LOCK]))}, "the whole seconds of the time SSM set")
        self.assertEqual(item["lockToken"], {"S": lock_lines(text)["token"]})
LOCK_A = "token=" + "a" * 32 + "\nholder=me:1\nidentity=arn:aws:iam::210987654321:user/setup-test\nroute=runner\nstarted=2026-12-14T10:00:00Z\ncommit=\ninputs=\nbuild="


class CopyCase(ShellBase):
    def test_d1329c_a_take_puts_the_item_from_ssms_answer_in_both_cli_forms_of_the_time(self) -> None:
        for form in ("iso", "wire"):
            with self.subTest(form=form):
                w = self.world()
                w.w.pop("params", None)
                w.w.pop("lock_items", None)
                w.save()
                self.set_scenario(cli_timestamp_format=form, ssm_clock_skew_s=-3600)
                self.sh(f"RN_LOCK_TOKEN={'a' * 32}\nrn_lock_put \"$TEXT\" take; echo \"rc=$? ok=$RN_ITEM_OK\"\n", TEXT=LOCK_A)
                self.assertEqual(self.param(), LOCK_A)
                self.assert_copy(LOCK_A)
                import time
                self.assertLess(int(self.item()["writtenEpochS"]["N"]), int(time.time()) - 3000, "SSM's time, an hour behind this machine's clock")
                ops = self.ops()
                put = max(i for i, op in enumerate(ops) if op == "ssm put-parameter")
                self.assertEqual(ops[put + 1:put + 3], ["ssm get-parameter", "dynamodb put-item"], "the read-back and the put follow the create")
                call = self.calls()[put + 2]
                self.assertEqual(call[call.index("--condition-expression") + 1], "attribute_not_exists(PK) OR lockToken <> :t OR ssmVersion < :v OR writtenEpochS < :w")

    def test_d1329c_a_multi_line_text_with_quotes_tabs_and_backslashes_comes_through_unchanged(self) -> None:
        text = LOCK_A.replace("inputs=", "inputs=\"q\" \\ back\tslash %s %d")
        self.sh("RN_LOCK_TOKEN=x\nrn_lock_put \"$TEXT\" take\n", TEXT=text)
        self.assertEqual(self.param(), text)
        self.assertEqual(self.item()["lockText"], {"S": text})

    def test_d1329c_a_renewal_copies_its_write_and_a_delayed_copy_never_replaces_a_newer_one(self) -> None:
        self.sh("rn_lock_put \"$TEXT\" take\nrn_lock_put \"$TEXT\"\nrn_lock_put \"$TEXT\"\n", TEXT=LOCK_A)
        self.assertEqual(self.item()["ssmVersion"], {"N": "3"})
        keep = [c for c in self.calls() if c[:2] == ["dynamodb", "put-item"]][-1]
        self.assertEqual(keep[keep.index("--condition-expression") + 1], "attribute_not_exists(PK) OR (lockToken = :t AND (ssmVersion < :v OR writtenEpochS < :w))")
        # another setup takes the stage after a stale replacement: its item names its own token
        other = LOCK_A.replace("a" * 32, "c" * 32)
        w = self.world()
        w.w["params"].pop(LOCK)
        w.w["param_versions"].pop(LOCK)
        w.save()
        self.sh("rn_lock_put \"$TEXT\" take\n", TEXT=other)
        self.assertEqual(self.item()["lockToken"], {"S": "c" * 32})
        # the earlier setup's renewal raced the replacement: its put of version 1 of its own text must leave the newer take
        w = self.world()
        w.put_param(LOCK, LOCK_A)
        w.save()
        writes = len(self.world().w.get("lock_item_writes", []))
        out = self.sh("rn_lock_item_put; echo \"rc=$? err=$AWS_ERR\"\n")
        self.assertIn("rc=0", out, "a newer copy is there: that counts as done")
        self.assertIn("ConditionalCheckFailedException", out, "the put was refused by its condition, not skipped")
        self.assertEqual(len(self.world().w.get("lock_item_writes", [])), writes, "the refused put wrote nothing")
        self.assertEqual(self.item()["lockToken"], {"S": "c" * 32}, "the item keeps the new token")

    def test_d1329c_a_missing_table_is_skipped_with_one_line(self) -> None:
        self.table(False)
        out = self.sh("rn_lock_put \"$TEXT\" take; echo \"rc=$? ok=$RN_ITEM_OK\"\n", TEXT=LOCK_A)
        self.assertIn("rc=0 ok=1", out)
        self.assertIsNone(self.item())
        self.assertEqual(self.log.read_text().count("does not exist yet"), 1, self.log.read_text())

    def test_d1329c_a_read_back_that_finds_no_parameter_puts_nothing(self) -> None:
        out = self.sh("rn_lock_item_put; echo \"rc=$?\"\n")
        self.assertIn("rc=0", out)
        self.assertNotIn("dynamodb put-item", self.ops())

    def test_d1329cfix_a_lock_re_created_with_the_same_token_is_copied_and_the_item_follows(self) -> None:
        """Review of issue 1329, part c: someone deletes only the parameter while setup holds the lock, and the renewal writes it again with the same
        token (--overwrite creates it at Version 1). The copy carries a later write time, so it replaces the earlier copy of a higher Version: the item
        follows the parameter and never freezes at the earlier text and time, which control-api would take for an abandoned lock after 30 minutes."""
        self.sh("rn_lock_put \"$TEXT\" take\nrn_lock_put \"$TEXT\"\nrn_lock_put \"$TEXT\"\n", TEXT=LOCK_A)
        self.assertEqual(self.item()["ssmVersion"], {"N": "3"})
        frozen = int(self.item()["writtenEpochS"]["N"])
        w = self.world()
        w.w["params"].pop(LOCK)
        w.w["param_versions"].pop(LOCK)
        w.w["param_times"].pop(LOCK)
        w.save()
        self.set_scenario(ssm_clock_skew_s=120)
        renewed = LOCK_A.replace("build=", "build=hamh-setup-runner:7")
        out = self.sh("rn_lock_put \"$TEXT\"; echo \"rc=$? ok=$RN_ITEM_OK\"\n", TEXT=renewed)
        self.assertIn("rc=0 ok=1", out)
        self.assertEqual(self.world().w["param_versions"][LOCK], 1, "TRIGGER PRESENT: the parameter was made again at Version 1")
        self.assert_copy(renewed)
        self.assertGreater(int(self.item()["writtenEpochS"]["N"]), frozen, "the item names the re-created parameter's time")
        keep = [c for c in self.calls() if c[:2] == ["dynamodb", "put-item"]][-1]
        self.assertEqual(keep[keep.index("--condition-expression") + 1],
                         "attribute_not_exists(PK) OR (lockToken = :t AND (ssmVersion < :v OR writtenEpochS < :w))")
        self.assertEqual(json.loads(keep[keep.index("--expression-attribute-values") + 1])[":w"], self.item()["writtenEpochS"])

    def test_d1329cfix_a_delayed_copy_of_the_same_acquisition_still_leaves_the_newer_copy(self) -> None:
        """A copy of an earlier write of the same acquisition (a lower Version and a time that is not later) reaches the table after a newer copy: it
        loses under the conditions with the write time, as it did before."""
        self.sh("rn_lock_put \"$TEXT\" take\n", TEXT=LOCK_A)
        newer = LOCK_A.replace("build=", "build=hamh-setup-runner:8")
        self.sh("rn_lock_put \"$TEXT\"\n", TEXT=newer)
        self.assertEqual(self.item()["lockText"], {"S": newer})
        # the delayed copy: the read-back of version 1 of this acquisition, with its earlier time
        w = self.world()
        w.w["params"][LOCK] = LOCK_A
        w.w["param_versions"][LOCK] = 1
        w.w["param_times"][LOCK] = float(self.item()["writtenEpochS"]["N"]) - 5
        w.save()
        for mode in ("", "take"):
            with self.subTest(mode=mode or "keep"):
                out = self.sh(f"rn_lock_item_put {mode}; echo \"rc=$? err=$AWS_ERR\"\n")
                self.assertIn("rc=0", out)
                self.assertIn("ConditionalCheckFailedException", out, "the put was refused by its condition")
                self.assertEqual(self.item()["lockText"], {"S": newer}, "the item keeps the newer copy")
        take = [c for c in self.calls() if c[:2] == ["dynamodb", "put-item"]][-1]
        self.assertEqual(take[take.index("--condition-expression") + 1],
                         "attribute_not_exists(PK) OR lockToken <> :t OR ssmVersion < :v OR writtenEpochS < :w")

    def test_d1329cfix_the_write_time_in_a_local_zone_with_and_without_a_colon(self) -> None:
        """The AWS CLI prints LastModifiedDate in the machine's local zone (-07:00, +05:30); an offset without a colon (+0530) means the same."""
        import time
        for offset in ("-07:00", "+05:30", "+0530", "-0700"):
            with self.subTest(offset=offset):
                w = self.world()
                w.w.pop("params", None)
                w.w.pop("lock_items", None)
                w.save()
                self.set_scenario(cli_utc_offset=offset)
                self.sh("rn_lock_put \"$TEXT\" take\n", TEXT=LOCK_A)
                self.assert_copy(LOCK_A)
                self.assertLess(abs(int(self.item()["writtenEpochS"]["N"]) - int(time.time())), 120, "the time SSM set, now")
        for shown, want in (("2026-12-14T03:00:00.123000-07:00", "1797242400"), ("2026-12-14T15:30:00+05:30", "1797242400"),
                            ("2026-12-14T15:30:00+0530", "1797242400"), ("2026-12-14T03:00:00-0700", "1797242400")):
            with self.subTest(shown=shown):
                self.assertEqual(self.sh(f"rn_lock_epoch '{shown}'\n").strip(), want)
class DeleteCase(ShellBase):
    def test_d1329c_a_release_deletes_its_own_tokens_item_first_and_leaves_anothers(self) -> None:
        self.sh(f"RN_LOCK_TOKEN={'a' * 32}\nrn_lock_put \"$TEXT\" take\nrn_lock_delete\n", TEXT=LOCK_A)
        ops = self.ops()
        self.assertEqual(ops[-2:], ["dynamodb delete-item", "ssm delete-parameter"], "the item first, then the parameter")
        dl = [c for c in self.calls() if c[:2] == ["dynamodb", "delete-item"]][-1]
        self.assertEqual(dl[dl.index("--condition-expression") + 1], "lockToken = :t")
        self.assertIsNone(self.item())
        self.assertIsNone(self.param())
        other = LOCK_A.replace("a" * 32, "c" * 32)
        self.sh("rn_lock_put \"$TEXT\" take\n", TEXT=other)
        self.sh(f"RN_LOCK_TOKEN={'a' * 32}\nrn_lock_delete\n")
        self.assertEqual(self.item()["lockToken"], {"S": "c" * 32}, "another acquisition's item stays")

    def test_d1329c_a_stale_replacement_deletes_the_item_only_while_its_text_is_the_text_judged_stale(self) -> None:
        self.sh("rn_lock_put \"$TEXT\" take\n", TEXT=LOCK_A)
        newer = LOCK_A.replace("build=", "build=hamh-setup-runner:9")
        self.sh("rn_lock_put \"$TEXT\"\n", TEXT=newer)
        self.sh("RN_LOCK_TOKEN=x RN_LOCK_SEEN=$SEEN\nrn_lock_delete seen || true\n", SEEN=LOCK_A)
        self.assertEqual(self.item()["lockText"], {"S": newer}, "the item holds another text than the one judged stale: it stays")
        self.sh("RN_LOCK_TOKEN=x RN_LOCK_SEEN=$SEEN\nrn_lock_delete seen || true\n", SEEN=newer)
        dl = [c for c in self.calls() if c[:2] == ["dynamodb", "delete-item"]][-1]
        self.assertEqual(dl[dl.index("--condition-expression") + 1], "lockText = :seen")
        self.assertIsNone(self.item())

    def test_d1329c_a_take_whose_item_put_fails_gives_the_lock_back_and_holds_none(self) -> None:
        self.set_scenario(lock_item_fails="PutItem")
        out = self.sh("RN_LOCK_HELD=0 RN_MODE=new RN_LOCK_LEGACY=0 SRC_COMMIT=c ACCT_DIGEST=d SETUP_EXPLICIT_SETTINGS='' CALLER_ARN=arn:aws:iam::1:user/u\n"
                      "rn_lock_value() { printf 'token=%s\\nroute=runner' \"$RN_LOCK_TOKEN\"; }\n"
                      "rn_lease_take_soft; echo \"rc=$? held=$RN_LOCK_HELD why=$RN_BLOCKED_WHY\"\n")
        self.assertIn("rc=1 held=0", out)
        self.assertIn("could not be written after the deploy lock", out)
        self.assertIsNone(self.param(), "the parameter it created is deleted")
        self.assertEqual(self.ops()[-2:], ["dynamodb delete-item", "ssm delete-parameter"])

    def test_d1329c_a_take_whose_read_back_fails_gives_the_lock_back_too(self) -> None:
        self.set_scenario(faults=[{"match": "ssm get-parameter", "readback": True, "exit": 254,
                                   "stderr": "An error occurred (ThrottlingException) when calling the GetParameter operation: Rate exceeded"}])
        out = self.sh("RN_LOCK_HELD=0 RN_MODE=new\nrn_lock_value() { printf 'token=%s\\nroute=runner' \"$RN_LOCK_TOKEN\"; }\n"
                      "rn_lease_take_soft; echo \"rc=$? held=$RN_LOCK_HELD why=$RN_BLOCKED_WHY\"\n")
        self.assertIn("rc=1 held=0", out)
        self.assertIn("ThrottlingException", out)
        self.assertIsNone(self.param(), "the parameter it created is deleted")
        self.assertIsNone(self.item())

    def test_d1329c_the_hand_delete_message_names_the_item_first(self) -> None:
        out = self.sh("RN_RELEASE_ERR=x RN_RELEASE_HINT='' RN_LOCK_OPEN=0 RN_LOCK_STARTS=''\nrn_release_kept echo\n")
        line = [ln for ln in out.splitlines() if "delete it:" in ln][0]
        item = f"aws dynamodb delete-item --table-name {TABLE} --key '{KEY}'"
        self.assertIn(item, line)
        self.assertLess(line.index(item), line.index(f"aws ssm delete-parameter --name {LOCK}"))


class FlowCase(WaitBase):
    """setup.sh from a stand-in checkout: the order of a take, the full.sh writers and the release."""

    WAIT = UpdateBase.UPDATE + ("--wait-for-runs", "5")

    def item(self):
        return self.world().get("lock_items", {}).get(TABLE)

    def item_writes(self) -> list:
        return self.world().get("lock_item_writes", [])

    def test_d1329c_an_update_copies_every_write_and_gives_the_item_back_with_the_lock(self) -> None:
        self.deployed()
        self.commit_more()
        self.looks(RUNS, RUNS, [], [])
        p = self.run_full(*self.WAIT, HAMH_SETUP_LOCK_REFRESH_SECONDS="0")
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.normalized_calls()
        # every write of the lock that setup makes (the stand-in build's own writes stand for deploy.py, held in test_d1329c_deploy.py) is followed by its copy
        writes = [i for i, c in enumerate(calls) if c[:2] == ["ssm", "put-parameter"] and LOCK in c]
        self.assertGreaterEqual(len(writes), 3, "TRIGGER PRESENT: the take, the record of the build and a renewal")
        for i in writes:
            self.assertEqual([c[:2] for c in calls[i + 1:i + 3]], [["ssm", "get-parameter"], ["dynamodb", "put-item"]], calls[i])
        self.assertEqual(len([c for c in calls if c[:2] == ["dynamodb", "put-item"]]), len(writes), "one put of the item for each write")
        create = next(i for i, c in enumerate(calls) if self.is_lock_create(c))
        self.assertEqual([c[:2] for c in calls[create + 1:create + 3]], [["ssm", "get-parameter"], ["dynamodb", "put-item"]],
                         "the item is put right after the create, before the pause and the look for active runs")
        first_look = next(i for i, c in enumerate(calls) if c[:2] == ["stepfunctions", "list-executions"] and i > create)
        self.assertLess(create + 2, first_look)
        self.assertIsNone(self.item(), "the release deleted the item")
        self.assertIsNone(self.lock_now())
        deletes = [c[:2] for c in calls if c[:2] in (["dynamodb", "delete-item"], ["ssm", "delete-parameter"])]
        self.assertEqual(deletes[-2:], [["dynamodb", "delete-item"], ["ssm", "delete-parameter"]])

    def test_d1329c_full_sh_writes_of_the_gate_copy_the_lock(self) -> None:
        self.deployed()
        self.commit_more()
        self.looks(RUNS, RUNS, RUNS, [], [])
        p = self.run_full(*self.WAIT, HAMH_SETUP_LOCK_REFRESH_SECONDS="0")
        self.assertEqual(p.returncode, 0, self.out(p))
        calls = self.normalized_calls()
        renewals = [i for i, c in enumerate(calls) if c[:2] == ["ssm", "put-parameter"] and LOCK in c and "--overwrite" in c]
        self.assertTrue(renewals, "TRIGGER PRESENT: full_gate_keep wrote the lock while it waited")
        for i in renewals:
            self.assertEqual([c[:2] for c in calls[i + 1:i + 3]], [["ssm", "get-parameter"], ["dynamodb", "put-item"]], calls[i])


class RunnerPolicyCase(unittest.TestCase):
    """The runner role writes the lock item and the control-api variable: the statements are held to the lock item and to the one function."""

    def test_d1329c_the_runner_may_put_the_lock_item_only_and_write_the_control_api_configuration_only(self) -> None:
        import setup_runner_support as sup
        pol = sup.policy()
        by_sid = {st["Sid"]: st for st in pol["statements"]}
        put = by_sid["WriteDeployLockItem"]
        self.assertEqual(sup.as_list(put["Action"]), ["dynamodb:PutItem"])
        self.assertEqual(put["Resource"], "arn:{partition}:dynamodb:{region}:{account}:table/hamh-direct-harness")
        self.assertEqual(put["Condition"], {"ForAllValues:StringEquals": {"dynamodb:LeadingKeys": "STAGE#deploy-lock"}, "Null": {"dynamodb:LeadingKeys": "false"}})
        fn = by_sid["ControlApiEnvironment"]
        self.assertEqual(sorted(sup.as_list(fn["Action"])), ["lambda:GetFunctionConfiguration", "lambda:UpdateFunctionConfiguration"])
        self.assertEqual(fn["Resource"], ["arn:{partition}:lambda:{region}:{account}:function:hamh-direct-control-api",
                                          "arn:{partition}:lambda:{region}:{account}:function:hamh-direct-run-session"])
        key = by_sid["StageDataKeyThroughDynamoDb"]
        self.assertEqual(sorted(sup.as_list(key["Action"])), ["kms:Decrypt", "kms:DescribeKey", "kms:GenerateDataKey"])
        self.assertEqual(key["Condition"]["StringEquals"], {"kms:ViaService": "dynamodb.{region}.amazonaws.com"})
        for action in ("dynamodb:DeleteItem", "dynamodb:UpdateItem", "lambda:UpdateFunctionCode", "lambda:InvokeFunction"):
            self.assertFalse(sup.is_allowed(pol["statements"], action), action)
        for c in pol["calls"]:
            if (c["script"], c["service"], c["operation"]) == ("scripts/lib/deploy.py", "dynamodb", "delete-item"):
                self.assertEqual(c["denied"], ["dynamodb:DeleteItem"])
                self.assertIn("guarded", c)
        boundary = {st["Sid"]: st for st in pol["boundary"]}
        self.assertTrue(sup.is_allowed(pol["boundary"], "lambda:UpdateFunctionConfiguration"))
        self.assertEqual(boundary["BoundaryControlApiEnvironment"]["Resource"], fn["Resource"])


if __name__ == "__main__":
    unittest.main()
