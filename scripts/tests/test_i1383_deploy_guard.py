"""Issue 1383: the guard of `--allow-active-runs` learns the protocol of a worker runtime version that a running run pins with no recorded protocol.

A stage on release 5.54 records no image protocol: neither the Run item's `imageProtocol` nor the parameter `/hamh/<stage>/<slug>-protocol/v<N>`. The worker of
each run writes it itself, in every object it stores: `versions.protocol` of each ended session's `summary.json` and the `protocol` of the header of each
transcript chunk. What these cases hold, on the fakes of `test_deploy.py` (no AWS):
- the guard learns the protocol of `v<N>` from the parameter, else from those records; one that is at least 1.76.0 and not newer than the tree's passes, and
  the deploy writes it create-only as the parameter of `v<N>` before `live` moves, once;
- `--check-guard` only reads: it passes on the same records and writes nothing;
- records that disagree, and no record at all, refuse; each refused run gets a line with its pin and the reason, and a refusal of several runs names each;
- a manual deploy that needs a new worker image meets the guard before the Lambda functions are built.
"""

from __future__ import annotations

import gzip
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_deploy as td  # noqa: E402

ULID = "01K5ZZZZZZZZZZZZZZZZZZZZZZ"
PARAM_V40 = "/hamh/direct/worker-python-instances-protocol/v40"
SENTENCE = "whose worker the stage can no longer serve; wait until it ends, then deploy again"


def summary(run: str, protocol: str) -> str:
    """The parts of a 5.54 `summary.json` the guard reads: the run, and the protocol of the worker that wrote it."""
    return json.dumps({"schemaVersion": 1, "runId": run, "agentId": "direct", "turn": 1, "outcome": "reported_done",
                       "versions": {"agentd": "0.1.0", "protocol": protocol}})


def chunk(protocol: str, seq: int = 0) -> bytes:
    """A transcript chunk as the 5.54 worker writes it: a gzip stream whose first line is the header."""
    header = {"v": 1, "seq": seq, "incarnation": ULID, "firstRec": 0, "lastRec": 0, "createdAt": "2026-12-14T15:00:00Z", "engine": "Cline",
              "protocol": protocol}
    return gzip.compress((json.dumps(header) + "\n" + json.dumps({"n": 0, "kind": "x"}) + "\n").encode())


class GuardLearnsCase(td.DeployCase):
    IRID = "hamh_direct_harness_worker_python_instances-xyz"

    def instances_stage(self) -> None:
        """A stage of this tree with the Instances part, and a commit that needs a new worker image."""
        self.versioned_stage()
        on = self.run_deploy("--stage", "direct", HAMH_COMPUTE_INSTANCES="on")
        self.assertEqual(on.returncode, 0, on.stdout + on.stderr)
        (self.root / "crates/agentd/src/main.rs").write_text("fn main() { let _ = 1383; }\n")
        td.git(self.root, "commit", "-q", "-am", "agentd change")

    def on_v40(self, *runs: str, version: str = "40") -> None:
        """RUNNING Instances runs pinned to `v<version>` by a release that recorded no protocol: no imageProtocol on the Run item."""
        agents = json.loads((self.state / "agents.json").read_text()) if (self.state / "agents.json").exists() else {}
        pins = json.loads((self.state / "pins.json").read_text()) if (self.state / "pins.json").exists() else {}
        for run in runs:
            agents[run] = "instances"
            pins[run] = {"endpoint": f"v{version}", "version": version, "recorded": False}
        (self.state / "agents.json").write_text(json.dumps(agents))
        (self.state / "pins.json").write_text(json.dumps(pins))
        self.running(*sorted(pins))

    def bucket(self) -> str:
        return f"s3://hamh-direct-harness-{td.ACCOUNT}"

    def put_summary(self, run: str, protocol: str, turn: int = 1) -> None:
        self.seed_s3(f"{self.bucket()}/runs/{run}/agents/direct/turns/{turn}/summary.json", summary(run, protocol))

    def put_chunk(self, run: str, protocol: str, seq: int = 0) -> None:
        p = self.seed_s3(f"{self.bucket()}/runs/{run}/agents/direct/turns/1/transcript/{seq:012d}.ndjson.gz", "")
        p.write_bytes(chunk(protocol, seq))

    def protocol_puts(self, name: str) -> list:
        return [c["args"] for c in self.log("aws") if c["args"][:2] == ["ssm", "put-parameter"] and name in c["args"]]

    def guard_lines(self, proc) -> list:
        return [ln for ln in proc.stdout.splitlines() if ln.startswith("deploy: run ")]

    def assert_went_ahead(self, proc) -> None:
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertNotIn("DEPLOY-REFUSED", proc.stdout)
        self.assertRegex(self.last(proc), r"^DEPLOY-PASS stage=direct ")

    def test_i1383_a_v40_run_with_no_protocol_and_a_summary_naming_1_76_0_goes_ahead_and_v40_is_recorded_once_before_live_moves(self) -> None:
        self.instances_stage()
        self.on_v40("01K5RUNA")
        self.put_summary("01K5RUNA", "1.76.0")
        self.assertNotIn(PARAM_V40, self.ssm())
        (self.state / "order.log").write_text("")
        proc = self.allow(HAMH_COMPUTE_INSTANCES="on")
        self.assert_went_ahead(proc)
        self.assertEqual(self.ssm().get(PARAM_V40), "1.76.0")
        puts = self.protocol_puts(PARAM_V40)
        self.assertEqual(len(puts), 1, "written once")
        self.assertNotIn("--overwrite", puts[0], "create-only")
        order = [w for w in self.order() if w.startswith(("live ", "protocol "))]
        self.assertIn(f"protocol {PARAM_V40}", order)
        moves = [i for i, w in enumerate(order) if w.startswith("live ")]
        self.assertTrue(moves, order)
        self.assertLess(order.index(f"protocol {PARAM_V40}"), moves[0], f"the parameter of v40 comes before live moves: {order}")
        self.assertIn(f"deploy: worker protocol 1.76.0 recorded for version 40 ({PARAM_V40})", proc.stdout)
        self.assertIn("deploy: worker protocol 1.76.0 of v40 on WorkerPythonInstances learned from ", proc.stdout, "the line the user guide names")
        self.assertIn("deploy: run 01K5RUNA is pinned to v40 (version 40, worker protocol 1.76.0): it stays on version 40, and the deploy keeps v40 "
                      "while the run runs", proc.stdout)

    def test_i1383_the_parameter_of_the_version_alone_is_enough(self) -> None:
        self.instances_stage()
        self.on_v40("01K5RUNA")
        d = self.ssm()
        d[PARAM_V40] = "1.76.0"
        (self.state / "ssm.json").write_text(json.dumps(d))
        proc = self.allow(HAMH_COMPUTE_INSTANCES="on")
        self.assert_went_ahead(proc)
        self.assertEqual(self.ssm().get(PARAM_V40), "1.76.0")
        self.assertEqual([p for p in self.protocol_puts(PARAM_V40) if "--overwrite" in p], [], "never overwritten")

    def test_i1383_a_transcript_chunk_header_alone_is_enough(self) -> None:
        self.instances_stage()
        self.on_v40("01K5RUNA")
        self.put_chunk("01K5RUNA", "1.76.0")
        proc = self.allow(HAMH_COMPUTE_INSTANCES="on")
        self.assert_went_ahead(proc)
        self.assertEqual(self.ssm().get(PARAM_V40), "1.76.0")

    def test_i1383_check_guard_learns_the_same_protocol_and_writes_nothing(self) -> None:
        self.instances_stage()
        self.on_v40("01K5RUNA")
        self.put_summary("01K5RUNA", "1.76.0")
        proc = self.run_deploy("--stage", "direct", "--check-guard", self.ALLOW, HAMH_COMPUTE_INSTANCES="on")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.last(proc), "DEPLOY-GUARD PASS stage=direct running=1")
        self.assertNotIn(PARAM_V40, self.ssm())
        self.assertEqual(self.protocol_puts(PARAM_V40), [])

    def test_i1383_records_that_disagree_refuse_and_write_nothing(self) -> None:
        self.instances_stage()
        self.on_v40("01K5RUNA", "01K5RUNB")
        self.put_summary("01K5RUNA", "1.76.0")
        self.put_chunk("01K5RUNB", "1.80.0")
        n = len(self.deploys())
        proc = self.allow(HAMH_COMPUTE_INSTANCES="on")
        line = self.assert_refused(proc, "guard")
        self.assertIn("run 01K5RUNA on v40", line)
        self.assertIn("run 01K5RUNB on v40", line)
        self.assertIn("deploy: run 01K5RUNA is pinned to v40: refused: the records of the workers of the runs on v40 name different protocols (1.76.0, 1.80.0)",
                      proc.stdout)
        self.assertEqual(len(self.deploys()), n, "no stack deploys")
        self.assertNotIn(PARAM_V40, self.ssm())

    def test_i1383_no_record_refuses_with_the_sentence_of_today_and_the_reason_on_the_line_of_the_run(self) -> None:
        self.instances_stage()
        self.on_v40("01K5RUNA")
        builds = self.lambda_builds()
        proc = self.allow(HAMH_COMPUTE_INSTANCES="on")
        line = self.assert_refused(proc, "guard")
        self.assertTrue(line.endswith(f":: run 01K5RUNA is pinned to v40, {SENTENCE}"), line)
        self.assertIn("deploy: run 01K5RUNA is pinned to v40: refused: its worker protocol is not recorded, and no record of its worker names one", proc.stdout)
        self.assertEqual(self.lambda_builds(), builds, "refused before the Lambda build")
    def test_i1383_a_record_that_cannot_be_read_refuses_the_deploy(self) -> None:
        # A failed download is no missing record: the version is refused with the read's reason, and the record of another run on it does not pass it.
        self.instances_stage()
        self.on_v40("01K5RUNA", "01K5RUNB")
        self.put_summary("01K5RUNA", "1.76.0")
        self.put_summary("01K5RUNB", "1.76.0")
        bad = self.state / "s3" / f"{self.bucket()}/runs/01K5RUNB/agents/direct/turns/1/summary.json".replace("/", "|")
        bad.write_text("")
        bad.chmod(0)
        try:
            proc = self.allow(HAMH_COMPUTE_INSTANCES="on")
        finally:
            bad.chmod(0o644)
        self.assert_refused(proc, "guard")
        self.assertIn("refused: the records of its worker could not be read (s3 cp: ", proc.stdout)
        self.assertNotIn(PARAM_V40, self.ssm())

    def test_i1383_a_learned_protocol_older_than_the_oldest_or_newer_than_the_tree_refuses(self) -> None:
        self.instances_stage()
        self.on_v40("01K5RUNA")
        for protocol, why in (("1.75.0", "its worker protocol 1.75.0 is older than the oldest the services answer (1.76.0)"),
                              ("1.99.0", "its worker protocol 1.99.0 is newer than the protocol of this tree (1.83.0)")):
            with self.subTest(protocol=protocol):
                self.put_summary("01K5RUNA", protocol)
                proc = self.allow(HAMH_COMPUTE_INSTANCES="on")
                self.assert_refused(proc, "guard")
                self.assertIn(f"deploy: run 01K5RUNA is pinned to v40: refused: {why}", proc.stdout)
                self.assertNotIn(PARAM_V40, self.ssm())

    def test_i1383_a_refusal_with_three_runs_names_all_three_with_their_versions(self) -> None:
        self.instances_stage()
        self.on_v40("01K5RUNA")
        self.on_v40("01K5RUNB", version="41")
        self.on_v40("01K5RUNC", version="42")
        self.put_summary("01K5RUNC", "1.70.0")
        proc = self.run_deploy("--stage", "direct", "--check-guard", self.ALLOW, HAMH_COMPUTE_INSTANCES="on")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        last = self.last(proc)
        self.assertTrue(last.startswith("DEPLOY-FAIL guard 3 running runs are pinned to worker versions the stage can no longer serve: "), last)
        for run, ep in (("01K5RUNA", "v40"), ("01K5RUNB", "v41"), ("01K5RUNC", "v42")):
            self.assertIn(f"run {run} on {ep} (", last)
        self.assertTrue(last.endswith("; wait until they end, then deploy again"), last)
        refused = self.allow(HAMH_COMPUTE_INSTANCES="on")
        self.assert_refused(refused, "guard", "3 running runs are pinned to worker versions the stage can no longer serve: ")
        self.assertEqual(len([ln for ln in self.guard_lines(refused) if ": refused: " in ln]), 3, refused.stdout)

    def test_i1383_a_manual_deploy_that_needs_a_new_worker_image_meets_the_guard_before_the_lambda_build(self) -> None:
        first = self.run_deploy("--stage", "direct")
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        (self.root / "crates/agentd/src/main.rs").write_text("fn main() { let _ = 1383; }\n")
        td.git(self.root, "commit", "-q", "-am", "agentd change")
        self.running("01K5RUNA")
        builds, n = self.lambda_builds(), len(self.deploys())
        proc = self.run_deploy("--stage", "direct")
        self.assert_refused(proc, "guard", "1 running run(s) on hamh-direct-run ")
        self.assertEqual(self.lambda_builds(), builds, "the Lambda functions are not built")
        self.assertEqual(len(self.deploys()), n)



# GuardLearnsCase borrows the fakes and helpers of test_deploy.DeployCase, not its cases: test_deploy.py runs those.
for _name in [n for n in dir(td.DeployCase) if n.startswith("test")]:
    setattr(GuardLearnsCase, _name, None)


if __name__ == "__main__":
    unittest.main()
