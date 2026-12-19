"""Issue 1436: the deploy writes the run-session function's variable HAMH_STAGE_DEPLOYED.

run-session reads the worker runtime's ARN, the Instances runtime's ARN, the capacity provider's id and the protocol of the version each runtime's `live` serves
from its own variable HAMH_STAGE_DEPLOYED, and the deploy lock from the harness table item, with no Parameter Store call (crates/run-session/src/stage_values.rs).
scripts/lib/deploy.py keeps that variable equal to the parameters with the machinery of the control-api variable (issue 1329, part c): it waits for the function,
reads its configuration, merges this one variable, checks the 4,096-byte limit, updates with the revision id and reads again after a PreconditionFailedException.
It writes the value

- from the parameters the function's own variables RUNTIME_ARN_PARAMETER, INSTANCES_RUNTIME_ARN_PARAMETER and CAPACITY_PROVIDER_ID_PARAMETER name (null for one
  that does not exist or a variable the function does not have), and from the protocol parameter of the version each runtime's `live` serves;
- right after the runtimes and orchestration stacks, and at step 7, at the end of `--relabel` and after the label lowering, where the control-api variable is
  written; right before the runtimes stack, which can replace a runtime or the capacity provider, it removes the variable, so run-session reads the parameters
  during that step and after a write that failed following the runtimes or orchestration stack, and a removal that fails stops the deploy before that stack (the review of issue 1436);
- never when it is unchanged; a function that does not exist yet is skipped with one line; any other failure, a failed read of the live versions included, is
  DEPLOY-FAIL control-environment.

The setup runner, in whose role the deploy runs on the full setup route, may read and update the configuration of both functions. The deploys run the real
scripts/deploy.sh against the fakes of test_deploy.py through the rig of test_d1329c_deploy.py. Nothing here calls AWS.
"""

from __future__ import annotations

import contextlib
import io
import json
import subprocess  # nosec B404: no process is started here; a case raises the exception of a call that got no answer in time
import sys
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import setup_runner_support as sup  # noqa: E402
import test_d1329c_deploy as dc  # noqa: E402

FUNCTION = "hamh-direct-run-session"
VARIABLE = "HAMH_STAGE_DEPLOYED"
RUNTIME_PARAMETER = "/hamh/direct/worker-python-runtime-arn"
PROTOCOL_V3 = "/hamh/direct/worker-python-protocol/v3"
# The fake runtimes stack writes the runtime ARN parameter with this id suffix (FAKE_RUNTIME_PARAMETER of test_deploy.FAKE_NODE).
SUFFIX = "AbCdEf1436"
ARN = "arn:aws:bedrock-agentcore:us-west-2:123456789012:runtime/hamh_direct_harness_worker_python-" + SUFFIX
CONTROL_ARN = "arn:{partition}:lambda:{region}:{account}:function:hamh-direct-control-api"
SESSION_ARN = "arn:{partition}:lambda:{region}:{account}:function:hamh-direct-run-session"


class SessionBase(dc.Base):
    """The deploy rig of test_d1329c_deploy.py with readers of the run-session function's environment and writes."""

    def session_variables(self) -> dict:
        p = self.state / "lambda-env-run-session.json"
        return json.loads(p.read_text())["Variables"] if p.exists() else {}

    def session_writes(self) -> list:
        p = self.state / "lambda-writes-run-session.log"
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []

    def session_updates(self, since: int = 0) -> list:
        return [a for a in self.calls(since) if a[:2] == ["lambda", "update-function-configuration"] and FUNCTION in a]

    def present(self, **env: str) -> dict:
        return {"FAKE_SESSION_FUNCTION": "present", "FAKE_RUNTIME_PARAMETER": SUFFIX, **env}

    def expected_session(self) -> dict:
        s = self.ssm()
        protocols = {PROTOCOL_V3: s[PROTOCOL_V3]} if PROTOCOL_V3 in s else {}
        return {"v": 1, "runtimeArn": s.get(RUNTIME_PARAMETER), "instancesRuntimeArn": None, "capacityProvider": None, "protocols": protocols}

    def session_deployer(self, **env: str):
        """A Deployer of this process on the fakes whose aws calls see the run-session function (`present`): its environment is copied when it is built."""
        dp, d = self.deployer()
        d.env.update(self.present(**env))
        return dp, d

    def cdk_deploys(self) -> list:
        return [(c["args"][2], c["n"]) for c in self.deploys()]

    def order(self) -> list:
        p = self.state / "order.log"
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []


class SessionEnvironmentCase(SessionBase):
    def test_d1436_the_value_is_the_parameters_the_function_names_and_the_live_protocol(self) -> None:
        proc = self.ok(**self.present())
        self.assertEqual(self.last(proc)[:11], "DEPLOY-PASS")
        value = self.session_variables()[VARIABLE]
        self.assertEqual(json.loads(value), self.expected_session())
        self.assertEqual(json.loads(value)["runtimeArn"], ARN, "the parameter RUNTIME_ARN_PARAMETER names")
        self.assertEqual(json.loads(value)["protocols"], {PROTOCOL_V3: "1.83.0"}, "the protocol of the version live serves")
        self.assertEqual(value, json.dumps(self.expected_session(), separators=(",", ":")), "compact JSON, members in their order")
        self.assertEqual(self.session_variables()["TABLE_NAME"], "hamh-direct-harness", "every other variable is kept")
        self.assertEqual(self.session_variables()["RUNTIME_ARN_PARAMETER"], RUNTIME_PARAMETER)
        said = [ln for ln in proc.stdout.splitlines() if VARIABLE + " of " + FUNCTION + " written" in ln]
        self.assertEqual(len(said), len(self.session_writes()), proc.stdout)
        self.assertNotIn("control_environment_run_session", json.dumps(self.records_written()), "the deploy record has no new member")

    def records_written(self) -> list:
        return [json.loads(p.read_text()) for p in sorted(self.records.glob("*.json"))] if self.records.is_dir() else []

    def test_d1436_it_is_written_right_after_each_stack_that_changed_a_parameter_and_at_step_7(self) -> None:
        self.ok(**self.present())
        self.assertEqual(json.loads(self.session_variables()[VARIABLE])["runtimeArn"], ARN)
        # A second deploy whose runtimes stack names another runtime: right after that stack, before the next stack starts, the variable holds the new ARN.
        dc.ControlEnvironmentCase.version_change(self)
        mark = len(self.calls())
        other = "XyZaBc1436"
        proc = self.ok(**self.present(FAKE_RUNTIME_PARAMETER=other))
        self.assertEqual(self.last(proc)[:11], "DEPLOY-PASS")
        stacks = self.cdk_deploys()
        runtimes = [n for name, n in stacks if name == "hamh-direct-runtimes"][-1]
        after = [n for name, n in stacks if n > runtimes]
        writes = [w for w in self.session_writes() if (json.loads(w["Variables"][VARIABLE])["runtimeArn"] or "").endswith(other)]
        self.assertTrue(writes, "the new ARN reached the variable")
        self.assertGreater(writes[0]["n"], runtimes, "after the runtimes stack")
        self.assertTrue(after, "TRIGGER PRESENT: a stack deploys after the runtimes stack")
        self.assertLess(writes[0]["n"], min(after), "and before the next stack starts")
        # The orchestration stack's update replaces the function's environment: the variable is written again after it.
        orchestration = [n for name, n in stacks if name == "hamh-direct-orchestration"][-1]
        self.assertTrue([w for w in self.session_writes() if w["n"] > orchestration], "written again after the orchestration stack")
        self.assertEqual(json.loads(self.session_variables()[VARIABLE]), self.expected_session())
        # Step 7: after the parameters and the label, before the settings record says deployed (the control-api variable's place).
        calls = self.calls(mark)
        deployed = next(i for i, a in enumerate(calls) if a[:2] == ["ssm", "put-parameter"] and dc.SETTINGS in a and "status=deployed" in " ".join(a))
        label = max(i for i, a in enumerate(calls) if a[:2] == ["ssm", "put-parameter"] and dc.LABEL in a)
        reads = [i for i, a in enumerate(calls) if a[:2] == ["lambda", "get-function-configuration"] and FUNCTION in a]
        self.assertTrue([i for i in reads if label < i < deployed], "read at step 7, after the label and before the record says deployed")

    def test_d1436_an_unchanged_value_writes_nothing(self) -> None:
        self.ok(**self.present())
        writes = len(self.session_writes())
        mark = len(self.calls())
        dp, d = self.session_deployer()
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(d.session_environment(), "unchanged")
        self.assertEqual(self.session_updates(mark), [])
        self.assertEqual(len(self.session_writes()), writes)
        self.assertIn("already holds", out.getvalue())

    def test_d1436_a_function_that_does_not_exist_yet_is_skipped_with_one_line_and_the_deploy_passes(self) -> None:
        proc = self.ok(FAKE_SESSION_FUNCTION="absent", FAKE_RUNTIME_PARAMETER=SUFFIX)
        self.assertEqual(self.last(proc)[:11], "DEPLOY-PASS")
        said = [ln for ln in proc.stdout.splitlines() if "does not exist yet" in ln and FUNCTION in ln]
        self.assertTrue(said, proc.stdout)
        looks = len([a for a in self.calls() if a[:3] == ["lambda", "wait", "function-updated"] and FUNCTION in a])
        self.assertEqual(len(said), looks, "one line for each look that finds no function")
        self.assertEqual(self.session_writes(), [])
        self.assertEqual(self.record()["status"], "deployed")
        # A fresh stage: the function appears with the orchestration stack and gets its variable then.
        self.ok(FAKE_SESSION_FUNCTION="after-orchestration", FAKE_RUNTIME_PARAMETER=SUFFIX)
        self.assertEqual(json.loads(self.session_variables()[VARIABLE]), self.expected_session())


    def test_d1436_another_writer_in_between_is_read_and_merged_again(self) -> None:
        self.ok(**self.present())
        (self.state / "lambda-env-run-session.json").unlink()
        mark = len(self.calls())
        dp, d = self.session_deployer(FAKE_SESSION_LAMBDA_PRECONDITION="2")
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(d.session_environment(), "written")
        updates = self.session_updates(mark)
        self.assertEqual([u[u.index("--revision-id") + 1] for u in updates], ["1", "2", "3"], "two refused for another writer, the third with its revision")
        self.assertEqual(self.session_variables()["OTHER_WRITER"], "2", "the other writer's variable is kept")
        self.assertEqual(json.loads(self.session_variables()[VARIABLE]), self.expected_session())

    def test_d1436_a_write_that_keeps_failing_or_would_pass_the_limit_fails_the_deploy(self) -> None:
        for env, words in (({"FAKE_SESSION_LAMBDA_FAILS": "1"}, "AccessDeniedException"), ({"FAKE_SESSION_LAMBDA_PRECONDITION": "9"}, "changed under each"),
                           ({"FAKE_SESSION_LAMBDA_PAD": "4000"}, "more than Lambda's 4096")):
            with self.subTest(env=env):
                for f in ("lambda-env-run-session.json", "lambda-preconditions-run-session"):
                    (self.state / f).unlink(missing_ok=True)
                proc = self.deploy(**self.present(**env))
                self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
                last = self.last(proc)
                self.assertTrue(last.startswith("DEPLOY-FAIL control-environment"), last)
                self.assertIn(words, last)
                self.assertIn(FUNCTION, last)
                self.assertNotEqual(self.record().get("status"), "deployed", "a failed write never ends in a recorded deploy")
                self.assertNotIn(VARIABLE, self.session_variables(), "nothing was written")

    def test_d1436_the_size_check_counts_the_utf8_bytes_of_the_merged_variables(self) -> None:
        self.ok(**self.present())
        dp, d = self.session_deployer()
        value = d.session_deployed_value(dict(json.loads((self.state / "lambda-env-run-session.json").read_text())["Variables"]))
        base = {"TABLE_NAME": "hamh-direct-harness", "RUNTIME_ARN_PARAMETER": RUNTIME_PARAMETER, "DEPLOY_LOCK_PARAMETER": "/hamh/direct/deploy-lock"}
        room = dp.LAMBDA_ENVIRONMENT_LIMIT - len(json.dumps(dict(base, PAD="", **{VARIABLE: value}), separators=(",", ":"), ensure_ascii=False).encode())
        for pad, ok in (("x" * room, True), ("x" * (room + 1), False), ("é" * (room // 2), True), ("é" * (room // 2 + 1), False)):
            (self.state / "lambda-env-run-session.json").write_text(json.dumps({"Variables": dict(base, PAD=pad), "RevisionId": 1}))
            with contextlib.redirect_stdout(io.StringIO()):
                if ok:
                    self.assertEqual(d.session_environment(), "written", len(pad))
                else:
                    with self.assertRaises(dp.Fail) as e:
                        d.session_environment()
                    self.assertEqual(e.exception.step, "control-environment")


class SessionValueCase(SessionBase):
    def test_d1436_a_lambda_call_that_gets_no_answer_in_time_names_the_function(self) -> None:
        dp, d = self.deployer()
        with mock.patch.object(d, "run", side_effect=subprocess.TimeoutExpired(["aws"], 600)):
            with self.assertRaises(dp.Fail) as e:
                d.lambda_call("lambda", "get-function-configuration", "--function-name", FUNCTION)
        self.assertEqual(e.exception.step, "control-environment")
        self.assertEqual(e.exception.detail, "lambda get-function-configuration " + FUNCTION + " got no answer in time")
    def test_d1436_a_parameter_that_does_not_exist_or_a_variable_the_function_lacks_is_null(self) -> None:
        dp, d = self.deployer()
        conf = {"TABLE_NAME": "hamh-direct-harness", "RUNTIME_ARN_PARAMETER": RUNTIME_PARAMETER,
                "INSTANCES_RUNTIME_ARN_PARAMETER": "/hamh/direct/worker-python-instances-runtime-arn"}
        value = json.loads(d.session_deployed_value(conf))
        self.assertEqual(value, {"v": 1, "runtimeArn": None, "instancesRuntimeArn": None, "capacityProvider": None, "protocols": {}})
        self.assertEqual(list(value), ["v", "runtimeArn", "instancesRuntimeArn", "capacityProvider", "protocols"], "members in their order")

    def test_d1436_only_the_live_version_of_a_runtime_the_function_names_gives_a_protocol(self) -> None:
        dp, d = self.deployer()
        params = {RUNTIME_PARAMETER: ARN, PROTOCOL_V3: "1.83.0", "/hamh/direct/worker-python-instances-protocol/v4": "1.84.0"}
        live = [{"name": "WorkerPython", "endpoint": {"liveVersion": "3"}},
                {"name": "WorkerPythonInstances", "endpoint": {"liveVersion": "4"}},
                {"name": "WorkerPython", "endpoint": {"liveVersion": "07"}},
                {"name": "WorkerPython", "endpoint": None},
                {"name": "SomethingElse", "endpoint": {"liveVersion": "5"}},
                {"name": "WorkerPython", "endpoint": {"liveVersion": "9"}}]

        def read_param(name: str) -> str | None:
            return params.get(name)
        with mock.patch.object(d, "live_versions", return_value=live), mock.patch.object(d, "read_param", side_effect=read_param):
            value = json.loads(d.session_deployed_value({"RUNTIME_ARN_PARAMETER": RUNTIME_PARAMETER}))
        self.assertEqual(value["protocols"], {PROTOCOL_V3: "1.83.0"},
                         "the Instances runtime the function does not name, a version that is no number, no live, another runtime and a missing parameter give none")
        self.assertEqual(value["runtimeArn"], ARN)

        def refused(name: str) -> str | None:
            raise dp.Fail("settings-read", "AccessDeniedException")
        with mock.patch.object(d, "live_versions", return_value=[]), mock.patch.object(d, "read_param", side_effect=refused):
            with self.assertRaises(dp.Fail) as e:
                d.session_deployed_value({"RUNTIME_ARN_PARAMETER": RUNTIME_PARAMETER})
        self.assertEqual(e.exception.step, "control-environment")
        self.assertIn(RUNTIME_PARAMETER, e.exception.detail)


class RemovalCase(SessionBase):
    """The review of issue 1436: a deploy at work may replace the runtimes and the capacity provider before it writes the variable again, and a session that
    run-session starts on a stale provider id is ended against the wrong provider. So the deploy removes the variable before the runtimes stack (run-session
    then reads the parameters during that step and after a failed write), stops when that removal fails, and writes the value again after the stack."""

    def second_deploy(self, **env: str):
        """A first deploy that writes the variable, then a deploy of a new release with `env`: its process, its stacks [(name, n)], the writes of the
        variable and the removals of it (each {Variables, RevisionId, n}, in their order)."""
        self.ok(**self.present())
        self.assertIn(VARIABLE, self.session_variables(), "TRIGGER PRESENT: the first deploy wrote the variable")
        dc.ControlEnvironmentCase.version_change(self)
        stacks, writes, removals = len(self.cdk_deploys()), len(self.session_writes()), len(self.session_removals())
        proc = self.deploy(**self.present(**env))
        return proc, self.cdk_deploys()[stacks:], self.session_writes()[writes:], self.session_removals()[removals:]

    def session_removals(self) -> list:
        p = self.state / "lambda-removals-run-session.log"
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []

    def test_d1436fix_the_variable_is_removed_right_before_the_runtimes_stack_and_written_right_after_it(self) -> None:
        proc, stacks, writes, removals = self.second_deploy(FAKE_RUNTIME_PARAMETER="XyZaBc1436")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        runtimes = [i for i, (name, _) in enumerate(stacks) if name == "hamh-direct-runtimes"]
        self.assertTrue(runtimes, "TRIGGER PRESENT: the runtimes stack deploys")
        for i in runtimes:
            n = stacks[i][1]
            before = [w for w in removals if w["n"] < n]
            self.assertTrue(before, "a removal of the variable before the runtimes stack")
            self.assertNotIn(VARIABLE, before[-1]["Variables"], "while the stack deploys, the function has no variable")
            self.assertGreater(before[-1]["n"], max([stacks[i - 1][1] if i else 0, *[w["n"] for w in writes if w["n"] < n]]),
                               "removed right before the stack, after the stack and the write before it")
            self.assertEqual(before[-1]["Variables"]["RUNTIME_ARN_PARAMETER"], RUNTIME_PARAMETER, "every other variable is kept")
            after = [w["n"] for w in writes + removals if w["n"] > n]
            following = stacks[i + 1][1] if i + 1 < len(stacks) else None
            self.assertTrue(after and min(after) in [w["n"] for w in writes], "written again after the stack")
            if following is not None:
                self.assertLess(min(after), following, "before the next stack starts")
        self.assertTrue(json.loads(self.session_variables()[VARIABLE])["runtimeArn"].endswith("XyZaBc1436"))
        self.assertTrue([ln for ln in proc.stdout.splitlines() if f"{VARIABLE} of {FUNCTION} removed" in ln], proc.stdout)

    def test_d1436fix_a_removal_that_fails_stops_the_deploy_before_the_runtimes_stack(self) -> None:
        proc, stacks, writes, removals = self.second_deploy(FAKE_SESSION_LAMBDA_FAILS="1")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        last = self.last(proc)
        self.assertTrue(last.startswith("DEPLOY-FAIL control-environment"), last)
        self.assertIn(FUNCTION, last)
        self.assertNotIn("hamh-direct-runtimes", [name for name, _ in stacks], "the runtimes stack is not deployed")
        self.assertEqual((writes, removals), ([], []))
        self.assertNotEqual(self.record().get("status"), "deployed")

    def test_d1436fix_the_value_follows_only_the_runtimes_and_orchestration_stacks_in_the_order_remove_stack_write(self) -> None:
        dp, d = self.deployer()
        events: list = []

        def cdk(*args: str, image: str | None) -> int:
            events.append(("cdk", args[1]))
            return 0

        def function_environment(fn: str, value_of, words: str) -> str:
            value = value_of({"TABLE_NAME": "hamh-direct-harness", VARIABLE: "earlier"})
            events.append((fn, "remove" if value is None else "write"))
            return "unchanged"
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.object(d, "cdk", side_effect=cdk))
            stack.enter_context(mock.patch.object(d, "function_environment", side_effect=function_environment))
            stack.enter_context(mock.patch.object(d, "session_deployed_value", return_value="value"))
            for name in ("begin_changes", "wait_runtimes_settled", "wait_runtimes_ready", "copy_lock_soft"):
                stack.enter_context(mock.patch.object(d, name, return_value=None))
            for short in dp.DEPLOY_PRIORITY:
                d.deploy_stack(f"hamh-direct-{short}", None)
        want: list = []
        for short in dp.DEPLOY_PRIORITY:
            if short == "runtimes":
                want.append((FUNCTION, "remove"))
            want.append(("cdk", f"hamh-direct-{short}"))
            if short in ("runtimes", "orchestration"):
                want.append((FUNCTION, "write"))
        self.assertEqual(events, want)

    def test_d1436fix_a_failure_of_the_live_versions_or_the_stack_outputs_is_control_environment_naming_the_function(self) -> None:
        dp, d = self.deployer()

        def throttled(*args: str, **kw) -> dict:
            raise dp.Fail("aws", "bedrock-agentcore-control get-agent-runtime-endpoint: ThrottlingException")
        cases = (({"side_effect": ValueError("invalid stack response")}, None, "invalid stack response"),
                 ({"return_value": {"WorkerPythonRuntimeId": "rid-1436"}}, throttled, "ThrottlingException"))
        for outputs, aws, words in cases:
            with self.subTest(words=words), contextlib.ExitStack() as stack:
                stack.enter_context(mock.patch.object(d, "outputs", **outputs))
                if aws is not None:
                    stack.enter_context(mock.patch.object(d, "aws", side_effect=aws))
                stack.enter_context(mock.patch.object(d, "read_param", return_value=None))
                with self.assertRaises(dp.Fail) as e:
                    d.session_deployed_value({"RUNTIME_ARN_PARAMETER": RUNTIME_PARAMETER})
                self.assertEqual(e.exception.step, "control-environment")
                self.assertIn(FUNCTION, e.exception.detail)
                self.assertIn(words, e.exception.detail)

    def test_d1436fix_a_removal_keeps_every_other_variable_and_a_function_without_it_gets_no_update(self) -> None:
        self.ok(**self.present())
        self.assertIn(VARIABLE, self.session_variables(), "TRIGGER PRESENT: the deploy wrote the variable")
        others = {k: v for k, v in self.session_variables().items() if k != VARIABLE}
        dp, d = self.session_deployer()
        mark = len(self.calls())
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(d.session_environment(remove=True), "removed")
        self.assertEqual(self.session_variables(), others, "only the variable is gone")
        self.assertEqual(len(self.session_updates(mark)), 1)
        mark = len(self.calls())
        with contextlib.redirect_stdout(out):
            self.assertEqual(d.session_environment(remove=True), "unchanged")
        self.assertEqual(self.session_updates(mark), [], "a function without the variable is not updated")
        self.assertIn(f"{FUNCTION} has no {VARIABLE}", out.getvalue())


class RunnerPolicyCase(unittest.TestCase):
    def test_d1436_the_runner_may_read_and_update_the_configuration_of_both_functions_only_before_the_expiry(self) -> None:
        pol = sup.policy()
        by_sid = {st["Sid"]: st for st in pol["statements"]}
        boundary = {st["Sid"]: st for st in pol["boundary"]}
        statements = sup.template()["Resources"]["RunnerRole"]["Properties"]["Policies"][0]["PolicyDocument"]["Statement"]
        in_template = sup.canonical_statements(statements)
        both = sorted([CONTROL_ARN, SESSION_ARN])
        self.assertEqual(sorted(sup.as_list(by_sid["ControlApiEnvironment"]["Resource"])), both)
        self.assertEqual(sorted(sup.as_list(boundary["BoundaryControlApiEnvironment"]["Resource"])), both)
        self.assertEqual(in_template["ControlApiEnvironment"]["Resource"], both, "the template")
        self.assertEqual(by_sid["ControlApiEnvironment"]["Condition"], {"DateLessThan": {"aws:CurrentTime": "{authorityExpires}"}})
        for arn in (CONTROL_ARN, SESSION_ARN):
            for action in ("lambda:GetFunctionConfiguration", "lambda:UpdateFunctionConfiguration"):
                self.assertTrue(sup.is_allowed_on(pol["boundary"], action, arn, {}), (action, arn))
        other = "arn:{partition}:lambda:{region}:{account}:function:hamh-direct-worker-api"
        self.assertFalse(sup.is_allowed_on(pol["boundary"], "lambda:UpdateFunctionConfiguration", other, {}), "no other function")
        header = (sup.REPO / "infra" / "setup-runner.yaml").read_text(encoding="utf-8").split("Resources:", 1)[0]
        self.assertIn("hamh-direct-run-session", header, "the header names both functions")

    def test_d1436_a_list_of_resources_is_allowed_only_when_each_one_is(self) -> None:
        allow = [{"Sid": "A", "Effect": "Allow", "Action": "lambda:GetFunctionConfiguration", "Resource": "arn:x:function:one"}]
        self.assertTrue(sup.is_allowed_on(allow, "lambda:GetFunctionConfiguration", ["arn:x:function:one"], {}))
        self.assertFalse(sup.is_allowed_on(allow, "lambda:GetFunctionConfiguration", ["arn:x:function:one", "arn:x:function:two"], {}))
        self.assertFalse(sup.is_allowed_on(allow, "lambda:GetFunctionConfiguration", [], {}), "an empty list allows nothing")


if __name__ == "__main__":
    unittest.main()

