"""Issue 1343: the deploy moves a worker runtime's `live` endpoint to a new version only after that version reads READY.

AgentCore refused to move `live` to a version that was still UPDATING ("Agent version 149 must be in READY status. Current status: UPDATING. (Status Code: 409)"),
and CloudFormation could not roll the runtimes stack back while that version was UPDATING. What these cases hold, on the fakes of `test_deploy.py` (no AWS):
- a deploy that makes a new runtime version runs the runtimes stack with `live` held where it is, waits for get-agent-runtime of that version to read READY, and
  only then runs the pass that moves `live` (on the base, `live` moved in the same pass);
- a new version that ends FAILED, or stays UPDATING past the bound, ends the deploy with `DEPLOY-FAIL runtime-ready`, after one sentence that names the runtime,
  the version, its status, the version `live` still serves and the next step; no pass moves `live`;
- a runtime with no `live` endpoint yet (a fresh stage) gets it only after its version reads READY.
"""

from __future__ import annotations

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_deploy as td  # noqa: E402

sys.path.insert(0, str(td.REPO / "scripts" / "lib"))
import deploy  # noqa: E402

RID = "hamh_direct_harness_worker_python-abc"


class ReadyBeforeLiveCase(td.DeployCase):
    def deploy(self, *args: str, **env: str):
        return self.run_deploy("--stage", "direct", *args, DEPLOY_RUNTIME_POLL_S="0", **env)

    def versioned(self) -> None:
        """The fake AgentCore models the versions of the worker runtime: a new configuration is a new version (versions.json)."""
        (self.state / "versions.json").write_text("{}")

    def stage_on_version_1(self) -> None:
        self.versioned()
        first = self.deploy()
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.assertEqual(self.live(), "1")

    def live(self) -> str | None:
        p = self.state / f"endpoints-{RID}.json"
        eps = json.loads(p.read_text()) if p.exists() else {}
        return (eps.get("live") or {}).get("liveVersion")

    def timed(self, name: str) -> list[dict]:
        p = self.state / f"{name}.log"
        return [json.loads(ln) for ln in p.read_text().splitlines()] if p.exists() else []

    def live_moves(self, mark: int) -> list[dict]:
        """The writes of `live` by the fake CDK after `mark` (order.log rows `live <version>`), with their time."""
        return [r for r in self.timed("order")[mark:] if r["what"].startswith("live ")]

    def runtimes_passes(self, mark: int) -> list[dict]:
        return [c for c in self.log("node")[mark:] if c["args"][:3] == ["cdk", "deploy", "hamh-direct-runtimes"]]

    def test_i1343_live_moves_only_after_the_new_version_reads_ready(self) -> None:
        self.stage_on_version_1()
        mark, reads = len(self.timed("order")), len(self.timed("runtime-reads"))
        proc = self.deploy("--bump-worker-version", FAKE_RUNTIME_PENDING="3")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.live(), "2", "live serves the new version at the end")
        updating = [r["n"] for r in self.timed("runtime-reads")[reads:]]
        self.assertEqual(len(updating), 3, "three reads found version 2 UPDATING")
        moves = self.live_moves(mark)
        self.assertEqual([m["what"] for m in moves], ["live 1", "live 2"], "the first pass holds live on version 1, the second moves it")
        self.assertGreater(moves[-1]["n"], max(updating), "live moves only after the last read that found the new version UPDATING")
        self.assertLess(moves[0]["n"], min(updating), "the version is made, with live held, before the wait")
        self.assertIn(f"deploy: runtime {RID} version 2 READY; live moves to it from version 1", proc.stdout)
        asked = [c["args"] for c in self.log("aws") if c["args"][:2] == ["bedrock-agentcore-control", "get-agent-runtime"]
                 and "--agent-runtime-version" in c["args"] and c["args"][c["args"].index("--agent-runtime-version") + 1] == "2"]
        self.assertTrue(asked, "the wait reads the new version itself")

    def test_i1343_a_new_version_that_ends_failed_leaves_live_where_it_is_and_says_so(self) -> None:
        self.stage_on_version_1()
        mark = len(self.log("node"))
        proc = self.deploy("--bump-worker-version", FAKE_RUNTIME_PENDING="1", FAKE_RUNTIME_ENDS="UPDATE_FAILED")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(self.last(proc), f"DEPLOY-FAIL runtime-ready {RID} UPDATE_FAILED")
        self.assertEqual(self.live(), "1", "live still serves version 1")
        self.assertEqual(len(self.runtimes_passes(mark)), 1, "no pass moves live")
        self.assertIn(f"deploy: runtime {RID} version 2 is UPDATE_FAILED, so this deploy did not move live, which still serves version 1. "
                      f"Read why with aws bedrock-agentcore-control get-agent-runtime --agent-runtime-id {RID} --agent-runtime-version 2, "
                      "fix the cause and deploy again, or deploy with --bump-worker-version (scripts/deploy.sh) to retry with nothing changed; "
                      "runs keep starting on version 1.", proc.stdout)

    def test_d1343fix_the_failed_sentence_names_the_retry_with_nothing_changed(self) -> None:
        self.stage_on_version_1()
        proc = self.deploy("--bump-worker-version", FAKE_RUNTIME_PENDING="1", FAKE_RUNTIME_ENDS="UPDATE_FAILED")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertIn(f"--agent-runtime-version 2, fix the cause and deploy again, or deploy with --bump-worker-version (scripts/deploy.sh) to retry with "
                      "nothing changed; runs keep starting on version 1.", proc.stdout)

    TOKEN = "c" * 32

    def under_setups_lock(self, *args: str, **env: str):
        """A deploy the way `./setup.sh --update` runs it, on its runner or on this machine: setup holds the stage's deploy lock and gives the deploy its token
        (HAMH_DEPLOY_LOCK_TOKEN), so the deploy takes no lock of its own (route manual)."""
        lines = (f"token={self.TOKEN}", "holder=ci-host:4242", f"identity=arn:aws:sts::{td.ACCOUNT}:assumed-role/hamh-setup-runner-role/b", "route=runner",
                 "started=2026-12-10T00:00:00Z", "commit=" + "c" * 40, "inputs=" + "d" * 64, "build=hamh-setup-runner:1")
        d = self.ssm()
        d["/hamh/direct/deploy-lock"] = "\n".join(lines)
        (self.state / "ssm.json").write_text(json.dumps(d))
        return self.deploy(*args, HAMH_DEPLOY_LOCK_TOKEN=self.TOKEN, DEPLOY_LOCK_SETTLE_S="0", **env)

    def test_i1343_a_failed_version_under_setups_lock_names_the_setup_update_to_retry(self) -> None:
        # Setup's user runs ./setup.sh, which has no --bump-worker-version: the sentence gives that user's own next step. The bump only makes the fake's
        # new version here; the sentence depends on the lock the deploy runs under.
        self.stage_on_version_1()
        proc = self.under_setups_lock("--bump-worker-version", FAKE_RUNTIME_PENDING="1", FAKE_RUNTIME_ENDS="UPDATE_FAILED")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(self.last(proc), f"DEPLOY-FAIL runtime-ready {RID} UPDATE_FAILED")
        self.assertIn(f"deploy: runtime {RID} version 2 is UPDATE_FAILED, so this deploy did not move live, which still serves version 1. "
                      f"Read why with aws bedrock-agentcore-control get-agent-runtime --agent-runtime-id {RID} --agent-runtime-version 2, "
                      "fix the cause, then run ./setup.sh --update again: the stage's record says this deploy did not finish, so setup deploys again; "
                      "runs keep starting on version 1.", proc.stdout)
        self.assertNotIn("--bump-worker-version (scripts/deploy.sh)", proc.stdout)
        # What the sentence says of the record holds: the failed deploy leaves `status=deploying`, so setup's next update deploys again.
        self.assertIn("status=deploying", self.ssm()["/hamh/direct/settings"].splitlines())

    def test_i1343_a_failed_version_of_a_deploy_run_by_hand_names_deploy_sh_to_retry(self) -> None:
        # A deploy run by hand takes the lock itself (route manual): its sentence keeps the retry of scripts/deploy.sh and names no setup.
        self.stage_on_version_1()
        proc = self.deploy("--bump-worker-version", FAKE_RUNTIME_PENDING="1", FAKE_RUNTIME_ENDS="UPDATE_FAILED")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertIn("deploy lock /hamh/direct/deploy-lock taken (route manual)", proc.stdout)
        self.assertIn("fix the cause and deploy again, or deploy with --bump-worker-version (scripts/deploy.sh) to retry with nothing changed; "
                      "runs keep starting on version 1.", proc.stdout)
        self.assertNotIn("./setup.sh --update", proc.stdout)

    def test_i1343_a_new_version_still_updating_past_the_bound_leaves_live_where_it_is_and_says_so(self) -> None:
        self.stage_on_version_1()
        mark = len(self.log("node"))
        proc = self.deploy("--bump-worker-version", FAKE_RUNTIME_PENDING="1000", DEPLOY_RUNTIME_TIMEOUT_S="0")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(self.last(proc), f"DEPLOY-FAIL runtime-ready {RID} UPDATING after 0 s")
        self.assertEqual(self.live(), "1", "live still serves version 1")
        self.assertEqual(len(self.runtimes_passes(mark)), 1, "no pass moves live")
        self.assertIn(f"deploy: runtime {RID} version 2 is still UPDATING after 0 s, so this deploy did not move live, which still serves version 1. "
                      "Deploy again once it reads READY; runs keep starting on version 1.", proc.stdout)

    def test_i1343_a_runtime_without_live_gets_it_only_after_its_version_reads_ready(self) -> None:
        self.versioned()
        proc = self.deploy(FAKE_RUNTIME_PENDING="2")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        updating = [r["n"] for r in self.timed("runtime-reads")]
        self.assertEqual(len(updating), 2)
        moves = self.live_moves(0)
        self.assertEqual([m["what"] for m in moves], ["live 1"], "live is made once, on version 1")
        self.assertGreater(moves[0]["n"], max(updating), "live is made only after version 1 reads READY")
        self.assertIn(f"deploy: runtime {RID} version 1 READY; live is made on it (the runtime had no live endpoint)", proc.stdout)

    def test_i1343_a_runtime_without_live_whose_version_fails_gets_no_live(self) -> None:
        self.versioned()
        proc = self.deploy(FAKE_RUNTIME_PENDING="1", FAKE_RUNTIME_ENDS="CREATE_FAILED")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(self.last(proc), f"DEPLOY-FAIL runtime-ready {RID} CREATE_FAILED")
        self.assertIsNone(self.live(), "no live endpoint was made")
        self.assertIn(f"deploy: runtime {RID} version 1 is CREATE_FAILED, so this deploy did not move live, which the runtime does not have yet. ", proc.stdout)

    def test_i1343_a_deploy_that_makes_no_new_version_runs_the_runtimes_stack_once(self) -> None:
        self.stage_on_version_1()
        mark = len(self.log("node"))
        proc = self.deploy()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(len(self.runtimes_passes(mark)), 1, "the same configuration makes no version, so live has nowhere to move")
        self.assertEqual(self.live(), "1")

    def test_i1343_the_bound_holds_the_v2_version_a_live_stage_saw_and_ten_minutes(self) -> None:
        # Issue 1343: a V2 version has been seen to read READY about 9 minutes (548 s) after it was made; CloudFormation gave up on moving
        # live after about 2 and a half minutes. The READY wait allows at least 10 minutes.
        self.assertLess(548, 600)
        self.assertGreaterEqual(deploy.RUNTIME_READY_TIMEOUT_S, 600)

    def test_i1343_a_long_wait_prints_progress_lines_while_it_lasts(self) -> None:
        # one line a minute at the 10 s poll (every RUNTIME_PROGRESS_READS reads): 13 reads that find the version UPDATING give two lines
        self.stage_on_version_1()
        proc = self.deploy("--bump-worker-version", FAKE_RUNTIME_PENDING="13")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        lines = [ln for ln in proc.stdout.splitlines() if ln.startswith(f"deploy: runtime {RID} is still UPDATING after ")]
        self.assertEqual(len(lines), 2, proc.stdout)
        self.assertRegex(lines[0], r" s \(read 6; up to 900 s\)$")
        self.assertEqual(deploy.RUNTIME_PROGRESS_READS, 6)


# ReadyBeforeLiveCase borrows the fakes and helpers of test_deploy.DeployCase, not its cases: test_deploy.py runs those.
for _name in [n for n in dir(td.DeployCase) if n.startswith("test")]:
    setattr(ReadyBeforeLiveCase, _name, None)


if __name__ == "__main__":
    unittest.main()

