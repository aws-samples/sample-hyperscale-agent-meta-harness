"""Issue 1383: `./setup.sh --update --allow-active-runs` makes the judgement of the deploy guard before the deploy lock, before the runner is installed and
before anything is built, in the dry run and in the update alike.

With `--allow-active-runs` an update whose plan may make a new worker runtime version (a new worker image, a rebuild of the Cline binary, or a stage whose
commit setup cannot compare) reads the pin of each running run with your credentials: its Run item, the protocol parameter of its `v<N>`, and else the records
its worker wrote (`summary.json`, the header of a transcript chunk). A run the stage can serve gets one line; a run it cannot serve ends the run with exit 7
through `setup_exit`, naming each such run with its version, and nothing is changed: no write of the deploy lock, no runner stack, no `codebuild start-build`.
The plan line says what was checked. The rows run `setup.sh` from a stand-in checkout against the stand-in AWS CLI, as test_setup_i1247_active_runs.py does.
"""

from __future__ import annotations

import gzip
import json
import unittest

import setup_fake_aws
from test_setup_update_scenarios import ScenarioBase

BUCKET = f"hamh-direct-harness-{setup_fake_aws.ACCOUNT}"
RUN_A, RUN_B, RUN_C = "01RUNAAAAAAAAAAAAAAAAAAAAA", "01RUNBBBBBBBBBBBBBBBBBBBBB", "01RUNCCCCCCCCCCCCCCCCCCCCC"
CHECKED = ("the active runs were checked before the lock and the build: the stage can serve the worker version of each, and the build refuses only when the "
           "worker runtime changes while a run's worker cannot be served")
PROTOCOL_TOML = '[package]\nname = "harness-protocol"\nversion = "1.88.0"\n'


def summary(run: str, protocol: str) -> bytes:
    return json.dumps({"schemaVersion": 1, "runId": run, "agentId": "direct", "turn": 1, "versions": {"agentd": "0.1.0", "protocol": protocol}}).encode()


def chunk(protocol: str) -> bytes:
    header = {"v": 1, "seq": 0, "incarnation": "01K5ZZZZZZZZZZZZZZZZZZZZZZ", "firstRec": 0, "lastRec": 0, "createdAt": "2026-12-14T15:00:00Z",
              "engine": "Cline", "protocol": protocol}
    return gzip.compress((json.dumps(header) + "\n" + json.dumps({"n": 0}) + "\n").encode())


class SetupJudgesBeforeTheLockCase(ScenarioBase):
    def stage_with_runs(self, *runs: str, version: str = "40") -> None:
        """A deployed stage with the Instances part, a commit of this tree's protocol that setup cannot compare with the stage's (a new runtime version may
        come), and `runs` working on the Instances runtime, pinned to `v<version>` with no protocol on their Run items."""
        self.set_scenario(instances_part=True)
        self.deployed()
        self.write_commit({"crates/harness-protocol/Cargo.toml": PROTOCOL_TOML}, "protocol of the tree")
        self.pin(*runs, version=version)

    def pin(self, *runs: str, version: str = "40") -> None:
        items = dict(self.scenario.get("run_items") or {})
        for run in runs:
            items[run] = {"endpoint": f"v{version}", "version": version, "compute": "instances"}
        self.set_scenario(run_items=items, executions={"hamh-direct-run": sorted(items)})

    def record(self, run: str, protocol: str, kind: str = "summary") -> None:
        key = f"runs/{run}/agents/direct/turns/1/" + ("summary.json" if kind == "summary" else "transcript/000000000000.ndjson.gz")
        self.seed_object(key, summary(run, protocol) if kind == "summary" else chunk(protocol), bucket=BUCKET)

    def marks(self) -> tuple:
        return len(self.mutations()), len(self.world().get("lock_writes", [])), self.count_calls("codebuild", "start-build"), \
            self.count_calls("ssm", "put-parameter"), self.count_calls("cloudformation", "deploy")

    def assert_nothing_changed(self, before: tuple) -> None:
        self.assertEqual(self.marks(), before, "no mutation, no write of the deploy lock, no start-build, no parameter, no runner stack")
        self.assertFalse(self.runner_installed())

    def test_i1383_a_v40_run_whose_worker_wrote_1_76_0_passes_in_the_dry_run_and_the_update_goes_ahead(self) -> None:
        self.stage_with_runs(RUN_A)
        self.record(RUN_A, "1.76.0")
        before = self.marks()
        dry = self.run_full(*self.UPDATE, "--allow-active-runs", "--dry-run")
        self.assertEqual(dry.returncode, 0, self.out(dry))
        plan = self.plan(dry)
        self.assertIn(CHECKED, plan)
        self.assertNotIn("active runs are not checked before the build", plan)
        self.assertIn(f"run {RUN_A} is pinned to v40 (version 40, worker protocol 1.76.0): it stays on version 40, and the deploy keeps v40 while the run runs",
                      plan)
        self.assert_nothing_changed(before)
        p = self.run_full(*self.UPDATE, "--allow-active-runs")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.count_calls("codebuild", "start-build"), before[2] + 1, "the update's build")

    def test_i1383_a_transcript_chunk_alone_is_enough_for_setup(self) -> None:
        self.stage_with_runs(RUN_A)
        self.record(RUN_A, "1.76.0", kind="chunk")
        dry = self.run_full(*self.UPDATE, "--allow-active-runs", "--dry-run")
        self.assertEqual(dry.returncode, 0, self.out(dry))
        self.assertIn("worker protocol 1.76.0", self.plan(dry))

    def test_i1383_an_unlearnable_protocol_ends_the_dry_run_and_the_update_with_exit_7_before_the_lock_the_runner_and_the_build(self) -> None:
        self.stage_with_runs(RUN_A)
        before = self.marks()
        for extra in (("--dry-run",), ()):
            with self.subTest(dry=bool(extra)):
                p = self.run_full(*self.UPDATE, "--allow-active-runs", *extra)
                self.assertEqual(p.returncode, 7, self.out(p))
                flat = self.flat(p)
                self.assertIn(f"run {RUN_A} is pinned to v40, whose worker the stage can no longer serve", flat)
                self.assertIn("its worker protocol is not recorded, and no record of its worker names one", flat)
                self.assertIn("The stage is unchanged and no runner was installed.", flat)
                self.assert_nothing_changed(before)

    def test_i1383_records_that_disagree_refuse_in_setup(self) -> None:
        self.stage_with_runs(RUN_A, RUN_B)
        self.record(RUN_A, "1.76.0")
        self.record(RUN_B, "1.80.0", kind="chunk")
        before = self.marks()
        p = self.run_full(*self.UPDATE, "--allow-active-runs")
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("the records of the workers of the runs on v40 name different protocols (1.76.0, 1.80.0)", self.flat(p))
        self.assert_nothing_changed(before)

    def unreadable_record_refuses(self, kind: str) -> None:
        # The deploy's guard refuses a version whose records it cannot read (deploy.py run_worker_protocols raises Fail("records")); setup makes the same
        # judgement before the lock, so a failed read of one run's record is no pass on the record of another run.
        self.stage_with_runs(RUN_A, RUN_B)
        self.record(RUN_A, "1.76.0")
        self.record(RUN_B, "1.76.0", kind=kind)
        self.set_scenario(faults=[{"match": f"s3 cp s3://{BUCKET}/runs/{RUN_B}/", "exit": 1,
                                   "stderr": "download failed: An error occurred (AccessDenied) when calling the GetObject operation: Access Denied"}])
        before = self.marks()
        p = self.run_full(*self.UPDATE, "--allow-active-runs", "--dry-run")
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("the records of its worker could not be read", self.flat(p))
        self.assert_nothing_changed(before)

    def test_i1383_a_record_that_cannot_be_read_refuses_in_setup_as_in_the_deploy(self) -> None:
        self.unreadable_record_refuses("chunk")

    def test_i1383_a_summary_that_cannot_be_read_refuses_in_setup_as_in_the_deploy(self) -> None:
        self.unreadable_record_refuses("summary")

    def test_i1383_a_refusal_of_three_runs_names_each_with_its_version(self) -> None:
        self.stage_with_runs(RUN_A)
        self.pin(RUN_B, version="41")
        self.pin(RUN_C, version="42")
        self.record(RUN_C, "1.70.0")
        before = self.marks()
        p = self.run_full(*self.UPDATE, "--allow-active-runs", "--dry-run")
        self.assertEqual(p.returncode, 7, self.out(p))
        flat = self.flat(p)
        self.assertIn("3 running runs are pinned to worker versions the stage can no longer serve", flat)
        for run, ep in ((RUN_A, "v40"), (RUN_B, "v41"), (RUN_C, "v42")):
            self.assertIn(f"run {run} on {ep} (", flat)
        self.assertIn("its worker protocol 1.70.0 is older than the oldest the services answer (1.76.0)", flat)
        self.assert_nothing_changed(before)


if __name__ == "__main__":
    unittest.main()
