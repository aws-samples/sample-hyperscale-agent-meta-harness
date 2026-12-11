"""Issue 774: the deploy engine (`scripts/lib/deploy.py`) follows the stage's platform version, `runtimePlatform` of the accounts.json entry (V1 when absent).

What these cases hold, on the fakes of `test_deploy.py` (no AWS):
- the runtime check wants the configured version on the live microVM runtime and prints it (`platform=V2` on a V2 stage, `platform=V1` otherwise); a live
  runtime on another version fails the deploy by name (`DEPLOY-FAIL runtime-flags <id>:platformVersion=...`), before any digest is written;
- a V2 create or update takes minutes (the AgentCore developer guide: "allow several minutes for a V2 runtime to reach READY"): before the runtimes stack the
  deploy waits while an operation on the runtime or its `live` endpoint is in progress, and a status that ends in FAILED there does not stop it (the stack's
  update repairs it or rolls it back to V1: the d774fix cases); after the stack it waits for READY, polling (`RUNTIME_READY_POLL_S`) up to
  `RUNTIME_READY_TIMEOUT_S`, and a status that ends in FAILED, or the time running out, fails the deploy by name;
- a ConflictException of the deploy's own AgentCore writes (an operation on the runtime is unfinished) waits for READY and retries, up to `CONFLICT_RETRIES`
  times with a doubling pause from `CONFLICT_PAUSE_S`, then fails by name;
- the platform version is part of what the runtime runs: a deploy that changes it says so (`deploy: runtime platform ...`), and it meets the deploy guard
  as every new runtime version does, before the Lambda build; the record holds `inputs.runtimePlatform`.
"""

from __future__ import annotations

import json
import os
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_deploy as td  # noqa: E402

sys.path.insert(0, str(td.REPO / "scripts" / "lib"))
import deploy  # noqa: E402

RID = "hamh_direct_harness_worker_python-abc"


class PlatformCase(td.DeployCase):
    def with_platform(self, platform: str | None) -> None:
        """The deployed tree's accounts.json, with `runtimePlatform` on the entry the cases deploy (history-profile) or without it."""
        doc = json.loads((self.root / "accounts.json").read_text())
        for e in doc["accounts"]:
            if e["profile"] == "history-profile":
                e.pop("runtimePlatform", None)
                if platform is not None:
                    e["runtimePlatform"] = platform
        (self.root / "accounts.json").write_text(json.dumps(doc, indent=2) + "\n")
        td.git(self.root, "commit", "-q", "--allow-empty", "-am", f"runtimePlatform {platform}")

    def deploy(self, **env: str):
        return self.run_deploy("--stage", "direct", DEPLOY_RUNTIME_POLL_S="0", **env)

    def record(self) -> dict:
        found = sorted(self.records.glob("*-deploy-direct-*.json"), key=lambda p: p.stat().st_mtime_ns)
        self.assertTrue(found)
        return json.loads(found[-1].read_text())

    def builds(self) -> int:
        return len([c for c in self.log("cargo") if c[:2] == ["lambda", "build"]])

    def test_i774_a_v2_stage_wants_v2_on_the_live_runtime_and_prints_it(self) -> None:
        self.with_platform("V2")
        proc = self.deploy()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn(f"deploy: runtime {RID} live=3 vpc=ok platform=V2 requireMMDSV2=true AGENTD_ENGINE_SANDBOX=uid", proc.stdout)
        self.assertEqual(self.record()["inputs"]["runtimePlatform"]["platform"], "V2")

    def test_i774_no_field_and_v1_want_v1_and_print_it_as_before(self) -> None:
        for platform in (None, "V1"):
            with self.subTest(platform=platform):
                self.setUp()
                self.with_platform(platform)
                proc = self.deploy()
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertIn(f"deploy: runtime {RID} live=3 vpc=ok platform=V1 requireMMDSV2=true AGENTD_ENGINE_SANDBOX=uid", proc.stdout)

    def test_i774_a_live_runtime_on_another_version_fails_by_name_and_writes_no_digest(self) -> None:
        for platform, live in (("V2", "V1"), (None, "V2")):
            with self.subTest(platform=platform, live=live):
                self.setUp()
                self.with_platform(platform)
                proc = self.deploy(FAKE_PLATFORM=live)
                self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
                self.assertEqual(self.last(proc), f"DEPLOY-FAIL runtime-flags {RID}:platformVersion={live}")
                self.assertEqual(self.digests_written(), {})

    def test_i774_a_slow_ready_is_waited_for_and_the_check_reads_the_runtime_after_it(self) -> None:
        self.with_platform("V2")
        proc = self.deploy(FAKE_RUNTIME_PENDING="4")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(len(self.log("runtime-reads")), 4, "four reads found the update unfinished, and the deploy read on until READY")
        self.assertIn(f"deploy: runtime {RID} is UPDATING; waiting for READY", proc.stdout)
        self.assertIn(f"deploy: runtime {RID} READY", proc.stdout)
        self.assertIn("platform=V2", proc.stdout)

    def test_i774_a_runtime_that_ends_failed_or_never_gets_ready_fails_by_name(self) -> None:
        self.with_platform("V2")
        failed = self.deploy(FAKE_RUNTIME_PENDING="1", FAKE_RUNTIME_ENDS="UPDATE_FAILED")
        self.assertEqual(failed.returncode, 1, failed.stdout + failed.stderr)
        self.assertEqual(self.last(failed), f"DEPLOY-FAIL runtime-ready {RID} UPDATE_FAILED")
        self.assertEqual(self.digests_written(), {})
        self.setUp()
        self.with_platform("V2")
        slow = self.deploy(FAKE_RUNTIME_PENDING="1000", DEPLOY_RUNTIME_TIMEOUT_S="0")
        self.assertEqual(slow.returncode, 1, slow.stdout + slow.stderr)
        self.assertEqual(self.last(slow), f"DEPLOY-FAIL runtime-ready {RID} UPDATING after 0 s")

    def test_i774_a_conflict_exception_is_retried_after_ready_and_then_succeeds(self) -> None:
        self.with_platform("V2")
        proc = self.deploy(FAKE_ENDPOINT_CONFLICTS="2", DEPLOY_CONFLICT_PAUSE_S="0")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        creates = [c["args"] for c in self.log("aws") if c["args"][:2] == ["bedrock-agentcore-control", "create-agent-runtime-endpoint"]]
        self.assertEqual(len(creates), 3, "two conflicts, then the create that succeeds")
        said = f"deploy: runtime {RID}: an operation on it is unfinished (ConflictException); waiting for READY, then retry"
        self.assertEqual(proc.stdout.count(said), 2)
        self.assertIn(f"deploy: endpoint v3 on {RID} serves version 3 (created)", proc.stdout)

    def test_i774_conflicts_past_the_bound_fail_by_name(self) -> None:
        self.with_platform("V2")
        proc = self.deploy(FAKE_ENDPOINT_CONFLICTS=str(deploy.CONFLICT_RETRIES + 1), DEPLOY_CONFLICT_PAUSE_S="0")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(self.last(proc),
                         f"DEPLOY-FAIL runtime-conflict {RID} create-agent-runtime-endpoint still conflicts after {deploy.CONFLICT_RETRIES} retries")

    def test_i774_a_conflict_on_the_delete_of_an_old_endpoint_is_retried_too(self) -> None:
        self.with_platform("V2")
        self.assertEqual(self.deploy().returncode, 0)
        eps = json.loads((self.state / f"endpoints-{RID}.json").read_text())
        for v in ("1", "2"):
            eps[f"v{v}"] = {"liveVersion": v, "targetVersion": v, "status": "READY"}
        (self.state / f"endpoints-{RID}.json").write_text(json.dumps(eps))
        proc = self.deploy(FAKE_DELETE_CONFLICTS="1", DEPLOY_CONFLICT_PAUSE_S="0")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn("deploy: endpoint v1 deleted (no running run pins it)", proc.stdout)
        self.assertEqual(proc.stdout.count(f"deploy: runtime {RID}: an operation on it is unfinished (ConflictException); waiting for READY, then retry"), 1)

    def test_i774_the_bounds_are_named_constants(self) -> None:
        # "allow several minutes for a V2 runtime to reach READY" (AgentCore developer guide, runtime-how-it-works): 15 minutes.
        self.assertEqual((deploy.RUNTIME_READY_TIMEOUT_S, deploy.RUNTIME_READY_POLL_S), (900, 10))
        self.assertEqual((deploy.CONFLICT_RETRIES, deploy.CONFLICT_PAUSE_S), (5, 10))

    def test_i774_the_runtime_and_its_live_endpoint_are_ready_before_the_runtimes_stack_changes(self) -> None:
        # An update of a runtime whose earlier operation is unfinished answers ConflictException, and `live` may still be UPDATING: the deploy waits for both
        # READY before it changes the runtimes stack, so every read that found them UPDATING comes before that stack's cdk call.
        self.with_platform("V2")
        self.assertEqual(self.deploy().returncode, 0)
        doc = json.loads((self.state / f"runtime-{RID}").read_text())
        doc["pending"] = 2
        (self.state / f"runtime-{RID}").write_text(json.dumps(doc))
        eps = json.loads((self.state / f"endpoints-{RID}.json").read_text())
        eps["live"]["pending"] = 3
        (self.state / f"endpoints-{RID}.json").write_text(json.dumps(eps))
        mark = len(self.log("node"))
        proc = self.deploy(DEPLOY_ENDPOINT_POLL_S="0")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        stack = next(c for c in self.log("node")[mark:] if c["args"][:3] == ["cdk", "deploy", "hamh-direct-runtimes"])
        runtime_reads = [r["n"] for r in self.log("runtime-reads")]
        live_reads = [r["n"] for r in self.log("endpoint-reads") if r["name"] == "live"]
        self.assertEqual((len(runtime_reads), len(live_reads)), (2, 3))
        self.assertTrue(all(n < stack["n"] for n in runtime_reads + live_reads), "the waits come before the runtimes stack changes")
        self.assertIn(f"deploy: endpoint live on {RID} is UPDATING; waiting for READY", proc.stdout)
        self.assertIn(f"deploy: endpoint live on {RID} READY", proc.stdout)

    def test_i774_a_live_endpoint_that_ends_failed_fails_by_name(self) -> None:
        self.with_platform("V2")
        self.assertEqual(self.deploy().returncode, 0)
        eps = json.loads((self.state / f"endpoints-{RID}.json").read_text())
        eps["live"] = {**eps["live"], "pending": 1, "status": "UPDATE_FAILED"}
        (self.state / f"endpoints-{RID}.json").write_text(json.dumps(eps))
        proc = self.deploy()
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(self.last(proc), f"DEPLOY-FAIL runtime-ready {RID} live UPDATE_FAILED")

    def failed_stage(self) -> None:
        """A V2 stage whose last runtime update failed: the runtime's newest version and its `live` endpoint answer UPDATE_FAILED (no operation in progress)."""
        self.with_platform("V2")
        self.assertEqual(self.deploy().returncode, 0)
        doc = json.loads((self.state / f"runtime-{RID}").read_text())
        doc["ends"] = "UPDATE_FAILED"
        (self.state / f"runtime-{RID}").write_text(json.dumps(doc))
        eps = json.loads((self.state / f"endpoints-{RID}.json").read_text())
        eps["live"] = {**eps["live"], "status": "UPDATE_FAILED"}
        (self.state / f"endpoints-{RID}.json").write_text(json.dumps(eps))

    def runtimes_stack_calls(self, mark: int) -> list[dict]:
        return [c for c in self.log("node")[mark:] if c["args"][:3] == ["cdk", "deploy", "hamh-direct-runtimes"]]

    def test_d774fix_a_failed_runtime_and_live_are_rolled_back_to_v1_by_a_plain_deploy(self) -> None:
        self.failed_stage()
        self.with_platform(None)
        mark = len(self.log("node"))
        proc = self.deploy(FAKE_STACK_MOVES_LIVE="1")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertTrue(self.runtimes_stack_calls(mark), "the deploy reached the runtimes stack's cdk call")
        self.assertEqual(json.loads((self.state / f"runtime-{RID}").read_text())["platformVersion"], "V1", "the update sent V1")
        self.assertIn(f"deploy: runtime {RID} is UPDATE_FAILED; no operation is in progress, so the runtimes stack may update it", proc.stdout)
        self.assertIn(f"deploy: endpoint live on {RID} is UPDATE_FAILED; no operation is in progress, so the runtimes stack may update it", proc.stdout)
        self.assertIn(f"deploy: runtime {RID} live=3 vpc=ok platform=V1 requireMMDSV2=true", proc.stdout)

    def test_d774fix_an_update_that_fails_again_after_the_stack_still_fails_by_name(self) -> None:
        # The same stage, repaired on V2, whose update ends UPDATE_FAILED again: the stack runs, and the wait after it fails the deploy before the runtime check.
        self.failed_stage()
        mark = len(self.log("node"))
        proc = self.deploy(FAKE_RUNTIME_PENDING="1", FAKE_RUNTIME_ENDS="UPDATE_FAILED", FAKE_STACK_MOVES_LIVE="1")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertTrue(self.runtimes_stack_calls(mark), "the deploy reached the runtimes stack's cdk call")
        self.assertEqual(self.last(proc), f"DEPLOY-FAIL runtime-ready {RID} UPDATE_FAILED")

    def test_i774_a_platform_change_meets_the_guard_before_the_lambda_build(self) -> None:
        first = self.deploy()
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.with_platform("V2")
        self.running("01K5RUNA")
        builds = self.builds()
        proc = self.deploy()
        self.assert_refused(proc, "guard", "1 running run(s)")
        self.assertEqual(self.builds(), builds, "no build")
        self.assertIn("deploy: runtime platform V2 (runtimePlatform of the account entry); the live worker runtime runs V1, so this deploy CHANGES it "
                      "and makes a new runtime version", proc.stdout)

    def test_i774_going_back_to_v1_is_a_change_too_and_the_record_holds_both(self) -> None:
        self.with_platform("V2")
        self.assertEqual(self.deploy().returncode, 0)
        self.with_platform(None)
        proc = self.deploy()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn("deploy: runtime platform V1 (the default: the account entry names no runtimePlatform); the live worker runtime runs V2, so this "
                      "deploy CHANGES it and makes a new runtime version", proc.stdout)
        self.assertEqual(self.record()["inputs"]["runtimePlatform"], {"platform": "V1", "previous": "V2", "change": True})
        self.assertIn("platform=V1", proc.stdout)


# PlatformCase borrows the fakes and helpers of test_deploy.DeployCase, not its cases: test_deploy.py runs those.
for _name in [n for n in dir(td.DeployCase) if n.startswith("test")]:
    setattr(PlatformCase, _name, None)


class PreStackWaitCase(unittest.TestCase):
    """Review of issue 774: the wait before the runtimes stack (`wait_while_in_progress`) waits exactly while an operation is in progress, and the wait after
    it (`wait_ready`) fails on a status that ends in FAILED. The statuses are stand-in answers; no AWS."""

    def setUp(self) -> None:
        self.d = object.__new__(deploy.Deployer)
        self.env = {k: os.environ.get(k) for k in ("DEPLOY_RUNTIME_POLL_S", "DEPLOY_RUNTIME_TIMEOUT_S")}
        os.environ["DEPLOY_RUNTIME_POLL_S"] = "0"
        os.environ["DEPLOY_RUNTIME_TIMEOUT_S"] = "60"

    def tearDown(self) -> None:
        for k, v in self.env.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v

    def answers(self, *statuses: str):
        seen = list(statuses)
        reads = []

        def read() -> dict:
            reads.append(seen[0])
            return {"status": seen.pop(0) if len(seen) > 1 else seen[0]}
        return read, reads

    def test_d774fix_the_wait_before_the_stack_waits_on_each_status_of_an_operation_in_progress(self) -> None:
        self.assertEqual(deploy.RUNTIME_IN_PROGRESS, ("CREATING", "UPDATING", "DELETING"))
        for status in deploy.RUNTIME_IN_PROGRESS:
            with self.subTest(status=status):
                read, reads = self.answers(status, status, "READY")
                self.assertEqual(self.d.wait_while_in_progress(read, "runtime r", "r"), {"status": "READY"})
                self.assertEqual(reads, [status, status, "READY"])

    def test_d774fix_the_wait_before_the_stack_returns_at_once_on_a_status_of_no_operation(self) -> None:
        for status in ("READY", "UPDATE_FAILED", "CREATE_FAILED", "SOME_LATER_STATUS"):
            with self.subTest(status=status):
                read, reads = self.answers(status, "READY")
                self.assertEqual(self.d.wait_while_in_progress(read, "runtime r", "r"), {"status": status})
                self.assertEqual(len(reads), 1)

    def test_d774fix_the_wait_after_the_stack_still_fails_on_a_failed_status(self) -> None:
        read, _ = self.answers("UPDATING", "UPDATE_FAILED")
        with self.assertRaises(deploy.Fail) as caught:
            self.d.wait_ready(read, "runtime r", "r")
        self.assertEqual((caught.exception.step, caught.exception.detail), ("runtime-ready", "r UPDATE_FAILED"))

    def test_d774fix_an_operation_still_in_progress_at_the_deadline_fails_the_wait_before_the_stack(self) -> None:
        os.environ["DEPLOY_RUNTIME_TIMEOUT_S"] = "0"
        read, _ = self.answers("UPDATING")
        with self.assertRaises(deploy.Fail) as caught:
            self.d.wait_while_in_progress(read, "runtime r", "r")
        self.assertEqual((caught.exception.step, caught.exception.detail), ("runtime-ready", "r UPDATING after 0 s"))


if __name__ == "__main__":
    unittest.main()
