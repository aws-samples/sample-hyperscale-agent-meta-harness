"""Issue 1329, part c: the deploy's side of a run start that makes no Parameter Store call.

The stage's API service reads the values that change only at a deploy from its variable HAMH_STAGE_DEPLOYED and the deploy lock from the harness table item
STAGE#deploy-lock / META. scripts/lib/deploy.py keeps both:

- the variable: `control_environment` at step 7 (after the parameters and the label, before the settings record says `deployed`), at the end of `--relabel` and
  after the label lowering writes the variable when it differs from the parameters, also when no parameter was written; it keeps the other variables, sends the
  revision id it read, reads again after a PreconditionFailedException and waits with `lambda wait function-updated`; a merged environment over 4,096 bytes and
  any other failed write are `DEPLOY-FAIL control-environment` with no `deployed` record (exit 1 for `--relabel`); a missing function is skipped with one line;
- the item: every write of the lock parameter is followed by a read-back and a put of the item with SSM's text, time (both forms of the CLI) and version, under
  the conditions of a take and of every other write; a release deletes only its own token's item, before the parameter; a take whose item put fails or times out
  gives the lock back and refuses; a missing table is skipped with one line and the lock is copied right after the data stack, before the control stack.

The deploys run the real scripts/deploy.sh against the fakes of test_deploy.py through the wrappers of test_setup_deploy_settings.py. Nothing here calls AWS.
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import re
import subprocess  # nosec B404: tests start the script under test with argument lists, never a shell string
import sys
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import deploy_fakes  # noqa: E402
import test_deploy as td  # noqa: E402
import test_setup_deploy_settings as ds  # noqa: E402

REPO = HERE.parents[1]
LOCK = "/hamh/direct/deploy-lock"
SETTINGS = "/hamh/direct/settings"
LABEL = "/hamh/direct/release-version"
TABLE = "hamh-direct-harness"
FUNCTION = "hamh-direct-control-api"
VARIABLE = "HAMH_STAGE_DEPLOYED"
TOKEN = "b" * 32


class Base(ds.SettingsBase):
    """The deploy rig of the settings cases, with readers of the lock item and of the control-api function's environment."""

    def run_deploy(self, *args: str, **env: str) -> subprocess.CompletedProcess:
        env.setdefault("DEPLOY_LOCK_SETTLE_S", "0")
        return super().run_deploy(*args, **env)

    def item(self):
        p = self.state / "dynamo-items.json"
        return json.loads(p.read_text()).get(TABLE) if p.exists() else None

    def item_writes(self) -> list:
        p = self.state / "item-writes.log"
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []

    def variables(self) -> dict:
        p = self.state / "lambda-env.json"
        return json.loads(p.read_text())["Variables"] if p.exists() else {}

    def lambda_writes(self) -> list:
        p = self.state / "lambda-writes.log"
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []

    def calls(self, since: int = 0) -> list:
        return self.aws_calls(since)

    def pairs(self, since: int = 0) -> list:
        return [tuple(a[:2]) if a[0] != "lambda" or a[1] != "wait" else ("lambda", "wait " + a[2]) for a in self.calls(since)]

    def expected_variable(self) -> dict:
        s = self.ssm()
        instances = s.get("/hamh/direct/worker-python-instances-runtime-arn") or ""
        return {"v": 1, "digest": s.get("/hamh/direct/deployment-digest"), "sourceTree": s.get("/hamh/direct/deployed-source-tree"),
                "label": s.get(LABEL), "instances": instances.startswith("arn:aws:bedrock-agentcore:")}

    def record(self) -> dict:
        return dict(line.split("=", 1) for line in self.ssm()[SETTINGS].splitlines() if "=" in line)
class ControlEnvironmentCase(Base):
    def test_d1329c_step_7_writes_the_variable_from_the_parameters_before_the_record_says_deployed(self) -> None:
        proc = self.ok()
        self.assertEqual(self.last(proc)[:11], "DEPLOY-PASS")
        self.assertEqual(json.loads(self.variables()[VARIABLE]), self.expected_variable(), "the variable is the parameters the deploy wrote")
        self.assertEqual(self.variables()[VARIABLE], json.dumps(self.expected_variable(), separators=(",", ":")), "compact JSON, members in their order")
        self.assertEqual(self.variables()["TABLE_NAME"], TABLE, "every other variable is kept")
        calls = self.calls()
        label = max(i for i, a in enumerate(calls) if a[:2] == ["ssm", "put-parameter"] and LABEL in a)
        update = next(i for i, a in enumerate(calls) if a[:2] == ["lambda", "update-function-configuration"])
        deployed = next(i for i, a in enumerate(calls) if a[:2] == ["ssm", "put-parameter"] and SETTINGS in a and "status=deployed" in " ".join(a))
        self.assertLess(label, update, "after the parameters and the label")
        self.assertLess(update, deployed, "before the settings record says deployed")
        up = calls[update]
        read = max(i for i, a in enumerate(calls[:update]) if a[:2] == ["lambda", "get-function-configuration"])
        self.assertEqual(up[up.index("--revision-id") + 1], "1", "the revision id of the read before it")
        self.assertEqual(calls[update + 1][:3], ["lambda", "wait", "function-updated"], "it waits for the update to end")
        self.assertIn(["lambda", "wait", "function-updated"], [a[:3] for a in calls[:read]], "and for any update under way before it reads")
        self.assertEqual(len(self.lambda_writes()), 1)
        self.assertEqual(len([ln for ln in proc.stdout.splitlines() if f"{VARIABLE} of {FUNCTION} written" in ln]), 1, proc.stdout)

    def version_change(self) -> None:
        (self.root / "infra" / "lib" / "app.ts").write_text("// app 2\n")
        (self.root / "VERSION").write_text("5.14\n")
        td.git(self.root, "add", ".")
        td.git(self.root, "commit", "-q", "-m", "release 5.14")

    def test_d1329c_a_second_deploy_after_a_stack_update_writes_the_variable_again(self) -> None:
        self.ok()
        first = self.variables()[VARIABLE]
        self.version_change()
        self.ok()
        self.assertEqual(len(self.lambda_writes()), 2, "the control stack's update removed the variable, and step 7 wrote it again")
        self.assertEqual(json.loads(self.variables()[VARIABLE]), self.expected_variable())
        self.assertNotEqual(self.variables()[VARIABLE], first)

    def test_d1329c_a_variable_already_equal_to_the_parameters_is_not_written(self) -> None:
        self.ok()
        mark = len(self.calls())
        dp, d = self.deployer()
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(d.control_environment(), "unchanged")
        self.assertEqual([a[:2] for a in self.calls(mark) if a[:2] == ["lambda", "update-function-configuration"]], [])
        self.assertIn("already holds", out.getvalue())

    def test_d1329c_another_writer_in_between_is_read_and_merged_again(self) -> None:
        proc = self.ok(FAKE_LAMBDA_PRECONDITION="2")
        self.assertEqual(self.last(proc)[:11], "DEPLOY-PASS")
        updates = [a for a in self.calls() if a[:2] == ["lambda", "update-function-configuration"]]
        self.assertEqual(len(updates), 3, "two refused for another writer's revision, the third with the revision read after it")
        self.assertEqual([u[u.index("--revision-id") + 1] for u in updates], ["1", "2", "3"])
        self.assertEqual(self.variables()["OTHER_WRITER"], "2", "the other writer's variable is kept: each try merges into what it read")
        self.assertEqual(json.loads(self.variables()[VARIABLE]), self.expected_variable())
    def test_d1329c_a_write_that_keeps_failing_or_would_pass_the_limit_records_no_deploy(self) -> None:
        for env, words in (({"FAKE_LAMBDA_FAILS": "1"}, "AccessDeniedException"), ({"FAKE_LAMBDA_PRECONDITION": "9"}, "changed under each"),
                           ({"FAKE_LAMBDA_PAD": "4000"}, "more than Lambda's 4096")):
            with self.subTest(env=env):
                for f in ("lambda-env.json", "lambda-preconditions"):
                    (self.state / f).unlink(missing_ok=True)
                proc = self.deploy(**env)
                self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
                last = self.last(proc)
                self.assertTrue(last.startswith("DEPLOY-FAIL control-environment"), last)
                self.assertIn(words, last)
                self.assertNotEqual(self.record().get("status"), "deployed", "a failed write never ends in a recorded deploy")
                self.assertNotIn(VARIABLE, self.variables(), "nothing was written")
                if "FAKE_LAMBDA_PAD" in env:
                    self.assertEqual(self.lambda_writes(), [], "nothing is dropped or cut to make room")

    def test_d1329c_the_size_check_counts_the_utf8_bytes_of_the_merged_variables(self) -> None:
        self.ok()
        dp, d = self.deployer()
        value = d.stage_deployed_value()
        base = {"TABLE_NAME": TABLE, "DEPLOYMENT_PARAMETER_PREFIX": "/hamh/direct"}
        room = dp.LAMBDA_ENVIRONMENT_LIMIT - len(json.dumps(dict(base, PAD="", **{VARIABLE: value}), separators=(",", ":"), ensure_ascii=False).encode())
        for pad, ok in (("x" * room, True), ("x" * (room + 1), False), ("é" * (room // 2), True), ("é" * (room // 2 + 1), False)):
            (self.state / "lambda-env.json").write_text(json.dumps({"Variables": dict(base, PAD=pad), "RevisionId": 1}))
            with contextlib.redirect_stdout(io.StringIO()):
                if ok:
                    self.assertEqual(d.control_environment(), "written", len(pad))
                else:
                    with self.assertRaises(dp.Fail) as e:
                        d.control_environment()
                    self.assertEqual(e.exception.step, "control-environment")

    def test_d1329c_a_function_that_does_not_exist_yet_is_skipped_with_one_line(self) -> None:
        proc = self.ok(FAKE_FUNCTION="absent")
        self.assertEqual(self.last(proc)[:11], "DEPLOY-PASS")
        said = [ln for ln in proc.stdout.splitlines() if "does not exist yet" in ln and FUNCTION in ln]
        self.assertEqual(len(said), 1, proc.stdout)
        self.assertEqual(self.record()["status"], "deployed")
        self.assertEqual(self.lambda_writes(), [])

    def label_commit(self, version: str) -> None:
        (self.root / "VERSION").write_text(version + "\n")
        (self.root / "README.md").write_text(f"x {version}\n")
        td.git(self.root, "add", ".")
        td.git(self.root, "commit", "-q", "-m", f"release {version}")

    def test_d1329c_relabel_writes_the_variable_also_when_the_label_is_already_right(self) -> None:
        self.ok()
        self.label_commit("5.14")
        proc = self.deploy("--relabel")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(json.loads(self.variables()[VARIABLE])["label"], self.ssm()[LABEL], "the variable carries the new label")
        self.assertTrue(self.ssm()[LABEL].startswith("5.14 "))
        # an earlier write that failed left the variable stale: a relabel that finds the label right repairs it
        stale = json.loads((self.state / "lambda-env.json").read_text())
        stale["Variables"][VARIABLE] = json.dumps(dict(self.expected_variable(), label="5.13 " + "0" * 64), separators=(",", ":"))
        (self.state / "lambda-env.json").write_text(json.dumps(stale))
        mark = len(self.calls())
        proc = self.deploy("--relabel")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn("unchanged", self.last(proc))
        self.assertEqual([a for a in self.calls(mark) if a[:2] == ["ssm", "put-parameter"] and LABEL in a], [], "no parameter was written")
        self.assertEqual(json.loads(self.variables()[VARIABLE]), self.expected_variable(), "the variable is repaired")

    def test_d1329c_a_relabel_whose_write_fails_exits_1(self) -> None:
        self.ok()
        self.label_commit("5.14")
        proc = self.deploy("--relabel", FAKE_LAMBDA_FAILS="1")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertTrue(self.last(proc).startswith("DEPLOY-FAIL control-environment"), self.last(proc))
        self.assertNotIn(LOCK, self.ssm(), "the lock is released after the failure")

    def test_d1329c_the_label_lowering_writes_the_variable_before_the_first_stack_change(self) -> None:
        self.ok()
        self.label_commit("5.14")
        self.assertEqual(self.deploy("--relabel").returncode, 0)
        (self.root / "infra" / "lib" / "app.ts").write_text("// app 3\n")
        self.label_commit("5.12")
        stacks = len(self.deploys())
        proc = self.deploy(FAKE_NO_V1_API_URL="1")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertGreater(len(self.deploys()), stacks, "TRIGGER PRESENT: a stack deploy ran after the lowering")
        self.assertTrue(self.ssm()[LABEL].startswith("5.12 "), "TRIGGER PRESENT: the label was lowered")
        lowered = [w for w in self.lambda_writes() if json.loads(w["Variables"].get(VARIABLE, "{}")).get("label", "").startswith("5.12 ")]
        self.assertEqual(len(lowered), 1, "the variable followed the lowered label")
class LockItemCase(Base):
    def item_puts(self) -> list:
        return [w["item"] for w in self.item_writes() if w["op"] == "put-item"]

    def assert_copy_of_ssm(self, item: dict) -> None:
        meta = json.loads((self.state / "ssm-meta.json").read_text())[LOCK]
        text = self.ssm()[LOCK]
        self.assertEqual(item["lockText"], {"S": text}, "the parameter's text exactly")
        self.assertEqual(item["ssmVersion"], {"N": str(meta["version"])})
        self.assertEqual(item["writtenEpochS"], {"N": str(int(meta["at"]))}, "the whole seconds of SSM's LastModifiedDate, not this machine's clock")
        self.assertEqual(item["lockToken"], {"S": dict(ln.split("=", 1) for ln in text.splitlines() if "=" in ln)["token"]})
        self.assertNotIn("value", item, "no attribute named with a DynamoDB reserved word")

    def test_d1329c_a_manual_take_puts_the_item_right_after_the_create_and_the_release_deletes_it_first(self) -> None:
        dp, d = self.deployer()
        with contextlib.redirect_stdout(io.StringIO()), mock.patch.object(dp.Deployer, "start_lock_keeper"):
            d.take_lock()
        calls = self.calls()
        create = next(i for i, a in enumerate(calls) if a[:2] == ["ssm", "put-parameter"] and LOCK in a)
        self.assertEqual(calls[create + 1][:2], ["ssm", "get-parameter"], "the read-back comes right after the create")
        self.assertEqual(calls[create + 2][:2], ["dynamodb", "put-item"], "and the item is put before anything else happens")
        put = calls[create + 2]
        self.assertEqual(put[put.index("--condition-expression") + 1], dp.LOCK_ITEM_TAKE)
        self.assert_copy_of_ssm(self.item())
        mark = len(self.calls())
        with contextlib.redirect_stdout(io.StringIO()):
            d.release_lock()
        after = [a[:2] for a in self.calls(mark)]
        self.assertEqual(after, [["ssm", "get-parameter"], ["dynamodb", "delete-item"], ["ssm", "delete-parameter"]], "the item first, then the parameter")
        dl = self.calls(mark)[1]
        self.assertEqual(dl[dl.index("--condition-expression") + 1], "lockToken = :t")
        self.assertIsNone(self.item())
        self.assertNotIn(LOCK, self.ssm())

    def test_d1329c_every_renewal_and_the_open_copy_what_ssm_holds_in_both_cli_forms_of_the_time(self) -> None:
        for form in ("iso", "wire"):
            with self.subTest(form=form):
                for f in ("dynamo-items.json", "item-writes.log", "ssm-meta.json"):
                    (self.state / f).unlink(missing_ok=True)
                self.seed_lock(TOKEN)
                env = {"FAKE_CLI_TIMESTAMP": "wire"} if form == "wire" else {}
                proc = self.ok(HAMH_DEPLOY_LOCK_TOKEN=TOKEN, FAKE_SSM_CLOCK_SKEW_S="-3600", **env)
                self.assertEqual(self.last(proc)[:11], "DEPLOY-PASS")
                puts = self.item_puts()
                self.assertGreaterEqual(len(puts), 2, "the copy at the start and the copy of the open")
                self.assertIn("deploys=no", puts[-1]["lockText"]["S"].splitlines(), "the open's text reaches the item")
                self.assert_copy_of_ssm(self.item())
                self.assertLess(int(self.item()["writtenEpochS"]["N"]), int(__import__("time").time()) - 3000, "SSM's time, an hour behind this clock")

    def test_d1329c_a_renewal_of_the_callers_lock_copies_it_after_each_write(self) -> None:
        self.seed_lock(TOKEN)
        dp, d = self.caller()
        for _ in range(3):
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertTrue(d.renew_caller_lock())
        self.assertEqual(len(self.item_puts()), 1 + 3, "the copy when the deploy started, then one after each renewal")
        self.assertEqual([p["ssmVersion"]["N"] for p in self.item_puts()[1:]], ["2", "3", "4"], "each copy names the version it was made from")
        self.assert_copy_of_ssm(self.item())

    def caller(self):
        dp, d = self.deployer()
        with mock.patch.dict(os.environ, {"HAMH_DEPLOY_LOCK_TOKEN": TOKEN}), mock.patch.object(dp.Deployer, "start_lock_keeper"), \
                contextlib.redirect_stdout(io.StringIO()):
            d.take_lock()
        return dp, d
    def test_d1329c_the_conditions_keep_a_newer_copy_and_let_a_take_replace_another_acquisition(self) -> None:
        dp = __import__("deploy")
        take, keep = dp.LOCK_ITEM_TAKE, dp.LOCK_ITEM_KEEP

        def item(token, version):
            return {"PK": {"S": "STAGE#deploy-lock"}, "lockToken": {"S": token}, "ssmVersion": {"N": str(version)}}

        def vals(token, version):
            # the write time of a copy (review of issue 1329, part c): these items hold none, so `writtenEpochS < :w` is false, as in DynamoDB
            return {":t": {"S": token}, ":v": {"N": str(version)}, ":w": {"N": "1797242400"}}

        holds = deploy_fakes.condition_holds
        self.assertTrue(holds(keep, None, vals("a", 1)), "a renewal may create a missing item: that fails closed")
        self.assertTrue(holds(keep, item("a", 3), vals("a", 4)), "a newer copy of the same acquisition replaces the older")
        self.assertFalse(holds(keep, item("a", 4), vals("a", 4)), "a copy whose version is not newer leaves the item")
        self.assertFalse(holds(keep, item("a", 5), vals("a", 4)), "a delayed copy leaves the newer one")
        self.assertFalse(holds(keep, item("b", 1), vals("a", 9)), "a delayed copy of an earlier acquisition never replaces a newer take")
        self.assertTrue(holds(take, item("a", 9), vals("b", 1)), "a take won the parameter, so it replaces a copy of another acquisition")
        self.assertFalse(holds(take, item("b", 2), vals("b", 1)), "but not a newer copy of its own")
        for expr in (take, keep, dp.LOCK_ITEM_MINE):
            words = [w for w in re.findall(r"[A-Za-z_][A-Za-z0-9_]*", expr) if w not in ("attribute_not_exists", "AND", "OR")]
            reserved = set((REPO / "crates/ham-core/assets/dynamodb-reserved-words.txt").read_text().lower().split())
            self.assertEqual([w for w in words if w.lower() in reserved], [], expr)

    def test_d1329c_a_delayed_copy_of_an_earlier_token_fails_after_a_new_take(self) -> None:
        self.seed_lock("a" * 32)
        dp, d = self.caller_of("a" * 32)
        # another setup replaces the stale lock and takes it: its item names its own token
        new = "\n".join(("token=" + "c" * 32, "holder=other:1", "route=runner", "started=2026-12-14T10:00:00Z", "commit=" + "e" * 40, "inputs=", "build="))
        self.set_ssm(LOCK, new)
        dp2, d2 = self.deployer()
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(d2.copy_lock_to_item(take=True), "written")
        # the earlier deploy's delayed copy of its own lock (its read-back raced the replacement and read its own text)
        self.set_ssm(LOCK, self.old_text("a" * 32), version=7)
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(d.copy_lock_to_item(), "newer")
        self.assertEqual(self.item()["lockToken"], {"S": "c" * 32}, "the item keeps the new token")

    def old_text(self, token: str) -> str:
        return "\n".join((f"token={token}", "holder=ci-host:4242", "route=runner", "started=2026-11-10T16:00:00Z", "commit=" + "c" * 40, "inputs=", "build="))

    def set_ssm(self, name: str, value: str, version: int = 1) -> None:
        d = self.ssm()
        d[name] = value
        (self.state / "ssm.json").write_text(json.dumps(d))
        p = self.state / "ssm-meta.json"
        meta = json.loads(p.read_text()) if p.exists() else {}
        meta[name] = {"version": version, "at": __import__("time").time()}
        p.write_text(json.dumps(meta))

    def caller_of(self, token: str):
        dp, d = self.deployer()
        with mock.patch.dict(os.environ, {"HAMH_DEPLOY_LOCK_TOKEN": token}), mock.patch.object(dp.Deployer, "start_lock_keeper"), \
                contextlib.redirect_stdout(io.StringIO()):
            d.take_lock()
        return dp, d

    def test_d1329c_a_release_deletes_only_its_own_tokens_item(self) -> None:
        dp, d = self.deployer()
        with contextlib.redirect_stdout(io.StringIO()), mock.patch.object(dp.Deployer, "start_lock_keeper"):
            d.take_lock()
        # the parameter is gone (an operator deleted it) and another acquisition's copy stands in the table
        self.set_ssm(LOCK, self.old_text("d" * 32))
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(d.copy_lock_to_item(take=True), "written")
        d2 = self.ssm()
        d2.pop(LOCK)
        (self.state / "ssm.json").write_text(json.dumps(d2))
        with contextlib.redirect_stdout(io.StringIO()):
            d.release_lock()
        self.assertEqual(self.item()["lockToken"], {"S": "d" * 32}, "another acquisition's item stays")
    def test_d1329cfix_a_lock_taken_again_with_the_same_token_after_a_delete_is_copied(self) -> None:
        """Review of issue 1329, part c: someone deletes only the lock parameter while the deploy runs; the renewal takes it again with the same token,
        and SSM starts it at Version 1. Its copy names a later write time, so it replaces the earlier copy of a higher Version: the item follows the
        parameter instead of freezing at the earlier text and time, which control-api would take for an abandoned lock after 30 minutes."""
        dp, d = self.deployer()
        with contextlib.redirect_stdout(io.StringIO()), mock.patch.object(dp.Deployer, "start_lock_keeper"):
            d.take_lock()
        d.lock_env = dict(d.env)
        for _ in range(2):
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertTrue(d.renew_lock())
        self.assertEqual(self.item()["ssmVersion"], {"N": "3"})
        frozen = int(self.item()["writtenEpochS"]["N"])
        gone = self.ssm()
        gone.pop(LOCK)
        (self.state / "ssm.json").write_text(json.dumps(gone))
        meta = json.loads((self.state / "ssm-meta.json").read_text())
        meta.pop(LOCK)
        (self.state / "ssm-meta.json").write_text(json.dumps(meta))
        d.lock_env = dict(d.env, FAKE_SSM_CLOCK_SKEW_S="120")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertTrue(d.renew_lock())
        self.assertIn("is taken again", out.getvalue())
        self.assertEqual(json.loads((self.state / "ssm-meta.json").read_text())[LOCK]["version"], 1, "TRIGGER PRESENT: the parameter starts at Version 1")
        self.assert_copy_of_ssm(self.item())
        self.assertGreater(int(self.item()["writtenEpochS"]["N"]), frozen)
        put = [a for a in self.calls() if a[:2] == ["dynamodb", "put-item"]][-1]
        self.assertEqual(put[put.index("--condition-expression") + 1],
                         "attribute_not_exists(PK) OR lockToken <> :t OR ssmVersion < :v OR writtenEpochS < :w")
        self.assertEqual(json.loads(put[put.index("--expression-attribute-values") + 1])[":w"], self.item()["writtenEpochS"])
        # and a renewal of the parameter made again is copied under the condition of every other write
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertTrue(d.renew_lock())
        self.assert_copy_of_ssm(self.item())
        keep = [a for a in self.calls() if a[:2] == ["dynamodb", "put-item"]][-1]
        self.assertEqual(keep[keep.index("--condition-expression") + 1],
                         "attribute_not_exists(PK) OR (lockToken = :t AND (ssmVersion < :v OR writtenEpochS < :w))")

    def test_d1329cfix_a_delayed_copy_of_the_same_acquisition_still_loses(self) -> None:
        """A copy of an earlier write of this acquisition (a lower Version, a time that is not later) reaches the table after a newer copy: under both
        conditions it leaves the newer copy, as SSM's time only moves forward within one acquisition."""
        dp, d = self.deployer()
        with contextlib.redirect_stdout(io.StringIO()), mock.patch.object(dp.Deployer, "start_lock_keeper"):
            d.take_lock()
        d.lock_env = dict(d.env)
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertTrue(d.renew_lock())
        newer = dict(self.item())
        meta = json.loads((self.state / "ssm-meta.json").read_text())
        meta[LOCK] = {"version": 1, "at": float(newer["writtenEpochS"]["N"]) - 5}
        (self.state / "ssm-meta.json").write_text(json.dumps(meta))
        for take in (False, True):
            with self.subTest(take=take), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(d.copy_lock_to_item(take=take), "newer")
            self.assertEqual(self.item(), newer, "the item keeps the newer copy")

    def test_d1329cfix_the_conditions_with_the_write_time(self) -> None:
        dp = __import__("deploy")
        take, keep = dp.LOCK_ITEM_TAKE, dp.LOCK_ITEM_KEEP
        self.assertEqual(keep, "attribute_not_exists(PK) OR (lockToken = :t AND (ssmVersion < :v OR writtenEpochS < :w))")
        self.assertEqual(take, "attribute_not_exists(PK) OR lockToken <> :t OR ssmVersion < :v OR writtenEpochS < :w")

        def item(token, version, at):
            return {"PK": {"S": "STAGE#deploy-lock"}, "lockToken": {"S": token}, "ssmVersion": {"N": str(version)}, "writtenEpochS": {"N": str(at)}}

        def vals(token, version, at):
            return {":t": {"S": token}, ":v": {"N": str(version)}, ":w": {"N": str(at)}}

        holds = deploy_fakes.condition_holds
        for cond in (take, keep):
            self.assertTrue(holds(cond, item("a", 9, 100), vals("a", 1, 200)), "the same token made again later: the item follows")
            self.assertFalse(holds(cond, item("a", 9, 200), vals("a", 8, 190)), "a delayed copy of the same acquisition loses")
            self.assertFalse(holds(cond, item("a", 9, 200), vals("a", 9, 200)), "the same copy again changes nothing")
            self.assertTrue(holds(cond, item("a", 3, 200), vals("a", 4, 200)), "a newer Version in the same second replaces the older")
        self.assertFalse(holds(keep, item("b", 1, 100), vals("a", 9, 900)), "a delayed copy of another acquisition never replaces it")
        self.assertTrue(holds(take, item("b", 1, 900), vals("a", 1, 100)), "a take replaces a copy of another acquisition")
        reserved = set((REPO / "crates/ham-core/assets/dynamodb-reserved-words.txt").read_text().lower().split())
        for expr in (take, keep):
            words = [w for w in re.findall(r"[A-Za-z_][A-Za-z0-9_]*", expr) if w not in ("attribute_not_exists", "AND", "OR")]
            self.assertEqual([w for w in words if w.lower() in reserved], [], expr)

    def test_d1329c_a_take_whose_item_put_fails_or_times_out_gives_the_lock_back_and_refuses(self) -> None:
        for env in ({"FAKE_ITEM_FAILS": "put-item"}, {"FAKE_ITEM_HANGS": "3"}):
            with self.subTest(env=env):
                for f in ("dynamo-items.json", "item-writes.log"):
                    (self.state / f).unlink(missing_ok=True)
                dp, d = self.deployer()
                d.env = dict(d.env, **env)
                mark = len(self.calls())
                with mock.patch.object(dp, "LOCK_ITEM_TIMEOUT_S", 1), mock.patch.object(dp.Deployer, "start_lock_keeper") as keeper, \
                        contextlib.redirect_stdout(io.StringIO()):
                    with self.assertRaises(dp.Fail) as e:
                        d.take_lock()
                self.assertEqual(e.exception.step, "lock")
                self.assertIn("given back", str(e.exception))
                keeper.assert_not_called()
                after = [a[:2] for a in self.calls(mark)]
                self.assertEqual(after[-2:], [["dynamodb", "delete-item"], ["ssm", "delete-parameter"]], "the item of its own token, then the parameter it created")
                dl = [a for a in self.calls(mark) if a[:2] == ["dynamodb", "delete-item"]][-1]
                self.assertEqual(json.loads(dl[dl.index("--expression-attribute-values") + 1]), {":t": {"S": d.lock_fields["token"]}})
                self.assertNotIn(LOCK, self.ssm())
                self.assertFalse(d.lock_owned)

    def test_d1329c_a_missing_table_is_skipped_and_the_lock_is_copied_after_the_data_stack(self) -> None:
        proc = self.ok(FAKE_TABLE="after-data")
        self.assertEqual(self.last(proc)[:11], "DEPLOY-PASS")
        said = [ln for ln in proc.stdout.splitlines() if "does not exist yet" in ln and TABLE in ln]
        self.assertEqual(len(said), 1, proc.stdout)
        deploys = [json.loads(line) for line in (self.state / "node-env.log").read_text().splitlines()]
        deploys = [o for o in deploys if o["args"][:2] == ["cdk", "deploy"]]
        refused = [o["n"] for o in (json.loads(line) for line in (self.state / "aws-order.log").read_text().splitlines()) if o["args"][:2] == ["dynamodb", "put-item"]]
        puts = [w["n"] for w in self.item_writes() if w["op"] == "put-item"]
        self.assertTrue(puts, "the lock reached the item once the table existed")
        self.assertLess(refused[0], puts[0], "TRIGGER PRESENT: the put of the take found no table")
        data_n = next(o["n"] for o in deploys if o["args"][2] == "hamh-direct-data")
        control_n = next(o["n"] for o in deploys if o["args"][2] == "hamh-direct-control")
        self.assertLess(data_n, puts[0], "after the data stack")
        self.assertLess(puts[0], control_n, "and before the control stack")
        self.assertIsNone(self.item(), "the release removed it")

    def test_d1329c_a_multi_line_lock_text_comes_through_the_cli_json_unchanged(self) -> None:
        text = ("token=" + TOKEN + "\nholder=h:1\nidentity=arn:aws:sts::1:assumed-role/x/y\nroute=runner\nstarted=2026-12-14T10:00:00Z\ncommit=\n"
                "inputs=\"quoted\" \\ tab\tend\nbuild=")
        self.set_ssm(LOCK, text)
        dp, d = self.deployer()
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(d.copy_lock_to_item(), "written")
        self.assertEqual(self.item()["lockText"]["S"], text)

    def test_d1329c_the_hand_delete_messages_name_the_item_first(self) -> None:
        dp = __import__("deploy")
        cmd = dp.lock_item_delete_command(TABLE)
        self.assertEqual(cmd, "aws dynamodb delete-item --table-name hamh-direct-harness --key '{\"PK\":{\"S\":\"STAGE#deploy-lock\"},\"SK\":{\"S\":\"META\"}}'")
        text = (REPO / "scripts/lib/deploy.py").read_text()
        told = [ln for ln in text.splitlines() if "aws ssm delete-parameter --name" in ln]
        self.assertTrue(told)
        for line in told:
            self.assertIn("lock_item_delete_command", line, line)
            self.assertLess(line.index("lock_item_delete_command"), line.index("aws ssm delete-parameter"), line)
class ScanCase(unittest.TestCase):
    def test_d1329c_no_put_or_delete_of_the_lock_parameter_outside_the_one_helper_per_language(self) -> None:
        text = (REPO / "scripts/lib/deploy.py").read_text()
        for m in re.finditer(r'"ssm", "(put-parameter|delete-parameter)"', text):
            start = text.rfind("\n    def ", 0, m.start())
            name = re.match(r"\n    def ([a-z_]+)", text[start:]).group(1)
            if name in ("put_param", "version_endpoints") or "protocol" in text[m.start():text.find("\n", m.end())]:
                continue  # the parameters that are not the lock: put_param (the digests, the label, the record), the protocol parameter
            self.assertIn(name, ("lock_put", "lock_delete"), f"deploy.py {name} writes the lock parameter")
        self.assertNotRegex(text, r"put_param\(\s*(self\.lock_name\(\)|name, self\.lock_value)", "the lock never goes through put_param")
        for rel in ("scripts/setup/runner.sh", "scripts/setup/full.sh"):
            lines = (REPO / rel).read_text().splitlines()
            for n, line in enumerate(lines, 1):
                if re.search(r"\bssm (put-parameter|delete-parameter)\b", line) and "rn_lock_name" in line:
                    fn = [ln for ln in lines[:n] if re.match(r"^[a-z_]+\(\) \{", ln)][-1]
                    self.assertTrue(fn.startswith(("rn_lock_put()", "rn_lock_delete()")), f"{rel}:{n} in {fn}: {line.strip()}")

    def test_d1329c_the_names_are_the_same_in_the_three_places(self) -> None:
        rust = (REPO / "crates/control-api/src/stage_values.rs").read_text()
        py = (REPO / "scripts/lib/deploy.py").read_text()
        sh = (REPO / "scripts/setup/runner.sh").read_text()
        for word in ("STAGE#deploy-lock", "lockText", "writtenEpochS", "ssmVersion", "lockToken"):
            self.assertIn(f'"{word}"', rust, f"{word} in stage_values.rs")
            self.assertIn(word, py, f"{word} in deploy.py")
            self.assertIn(word, sh, f"{word} in runner.sh")
        self.assertIn('"HAMH_STAGE_DEPLOYED"', rust)
        dp = __import__("deploy")
        self.assertEqual((dp.LOCK_ITEM_PK, dp.LOCK_ITEM_SK, dp.STAGE_DEPLOYED_VARIABLE), ("STAGE#deploy-lock", "META", "HAMH_STAGE_DEPLOYED"))
        self.assertIn('LOCK_ITEM_SK: &str = "META"', rust)

    def test_d1329c_the_cli_forms_of_the_write_time(self) -> None:
        dp = __import__("deploy")
        for value, want in (("2026-12-14T10:00:00.123000+00:00", 1797242400), ("2026-12-14T11:00:00+01:00", 1797242400), ("2026-12-14T10:00:00Z", 1797242400),
                            (1797242400.987, 1797242400), ("1797242400.5", 1797242400), (1797242400, 1797242400)):
            self.assertEqual(dp.lock_written_epoch(value), want, value)
        for bad in (None, "", "soon", True, "2026-12-14"):
            self.assertIsNone(dp.lock_written_epoch(bad), bad)


if __name__ == "__main__":
    unittest.main()
