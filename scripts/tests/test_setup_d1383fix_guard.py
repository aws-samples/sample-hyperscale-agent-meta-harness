"""The review of issue 1383: setup's judgement before the deploy lock reads the records of a run's worker as the deploy guard reads them.

- A first transcript chunk larger than a pipe buffer is read whole: the AWS CLI, a Python program that ignores SIGPIPE, exits 1 when its reader closes the pipe
  early (the stand-in `s3 cp` does the same), so a reader that stops at the first line would refuse an update the deploy guard lets through.
- A read of the version's protocol parameter that fails for a reason other than not-found refuses, as deploy.py `read_param` does (`settings-read`), instead of
  falling back to the run records.
- Only the keys deploy.py `run_worker_protocols` takes count: `turns/<N>/summary.json` with N from 1 without a leading zero and the 12-digit chunk names of
  turn 1, and the cap of 50 summaries applies in the numeric order of the turns, not in the order S3 lists the keys.

The rows run `setup.sh` from a stand-in checkout against the stand-in AWS CLI, on the helpers of test_i1383_setup_guard.py.
"""

from __future__ import annotations

import base64
import gzip
import json
import os
import sys
import unittest
from pathlib import Path

import test_i1383_setup_guard as guard
from test_setup_update_scenarios import ScenarioBase

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "lib"))
import deploy  # noqa: E402  the deploy guard whose reads setup must match

BUCKET, RUN_A = guard.BUCKET, guard.RUN_A
TURNS = f"runs/{RUN_A}/agents/direct/turns/"
PARAM = "/hamh/direct/worker-python-instances-protocol/v40"


def large_chunk(protocol: str) -> bytes:
    """A transcript chunk whose header names `protocol`, followed by lines of incompressible text: several hundred KiB compressed, under the 1 MiB limit."""
    header = {"v": 1, "seq": 0, "incarnation": "01K5ZZZZZZZZZZZZZZZZZZZZZZ", "firstRec": 0, "lastRec": 99, "createdAt": "2026-12-14T15:00:00Z",
              "engine": "Cline", "protocol": protocol}
    lines = [json.dumps(header)]
    for n in range(96):
        lines.append(json.dumps({"n": n, "text": base64.b64encode(os.urandom(6 * 1024)).decode()}))
    return gzip.compress(("\n".join(lines) + "\n").encode())


def header_chunk(protocol: str, length: int) -> bytes:
    """A transcript chunk whose first line, the header that names `protocol`, is `length` bytes long (padded with a member no reader takes)."""
    header = {"v": 1, "seq": 0, "engine": "Cline", "protocol": protocol, "pad": ""}
    header["pad"] = "x" * (length - len(json.dumps(header)))
    line = json.dumps(header)
    assert len(line) == length
    return gzip.compress((line + "\n" + json.dumps({"n": 0}) + "\n").encode())


class SetupReadsLikeTheGuardCase(ScenarioBase):
    stage_with_runs = guard.SetupJudgesBeforeTheLockCase.stage_with_runs
    pin = guard.SetupJudgesBeforeTheLockCase.pin
    record = guard.SetupJudgesBeforeTheLockCase.record
    marks = guard.SetupJudgesBeforeTheLockCase.marks
    assert_nothing_changed = guard.SetupJudgesBeforeTheLockCase.assert_nothing_changed

    def dry(self):
        return self.run_full(*self.UPDATE, "--allow-active-runs", "--dry-run")

    def test_d1383fix_a_first_chunk_larger_than_a_pipe_buffer_is_read_and_the_update_goes_ahead(self) -> None:
        body = large_chunk("1.76.0")
        self.assertGreater(len(body), 400 * 1024, "the chunk is larger than any pipe buffer")
        self.assertLessEqual(len(body), 1 << 20, "the chunk is within the 1 MiB setup reads")
        self.stage_with_runs(RUN_A)
        self.seed_object(TURNS + "1/transcript/000000000000.ndjson.gz", body, bucket=BUCKET)
        before = self.marks()
        p = self.dry()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn("could not be read", self.flat(p))
        self.assertIn(f"run {RUN_A} is pinned to v40 (version 40, worker protocol 1.76.0)", self.plan(p))
        self.assert_nothing_changed(before)

    def header_of(self, length: int):
        self.stage_with_runs(RUN_A)
        self.seed_object(TURNS + "1/transcript/000000000000.ndjson.gz", header_chunk("1.76.0", length), bucket=BUCKET)
        return self.dry()

    def test_d1383fix_a_header_of_8192_bytes_names_its_protocol_as_in_the_deploy(self) -> None:
        # deploy.py chunk_protocol inflates CHUNK_HEADER_BYTES (8192) and takes the text before the first newline: a header of 8192 bytes names its
        # protocol there, so setup must take it too, or it refuses an update the deploy guard lets through.
        self.assertEqual(deploy.chunk_protocol(header_chunk("1.76.0", deploy.CHUNK_HEADER_BYTES)), "1.76.0")
        p = self.header_of(deploy.CHUNK_HEADER_BYTES)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"run {RUN_A} is pinned to v40 (version 40, worker protocol 1.76.0)", self.plan(p))

    def test_d1383fix_a_header_longer_than_8192_bytes_names_nothing_as_in_the_deploy(self) -> None:
        self.assertIsNone(deploy.chunk_protocol(header_chunk("1.76.0", deploy.CHUNK_HEADER_BYTES + 1)))
        p = self.header_of(deploy.CHUNK_HEADER_BYTES + 1)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("its worker protocol is not recorded, and no record of its worker names one", self.flat(p))

    def test_d1383fix_a_protocol_parameter_that_cannot_be_read_refuses_and_reads_no_run_record(self) -> None:
        self.stage_with_runs(RUN_A)
        self.record(RUN_A, "1.76.0")
        self.set_scenario(faults=[{"match": f"ssm get-parameter --name {PARAM}", "exit": 254,
                                   "stderr": "An error occurred (AccessDeniedException) when calling the GetParameter operation: not authorized"}])
        before = self.marks()
        p = self.dry()
        self.assertEqual(p.returncode, 7, self.out(p))
        flat = self.flat(p)
        self.assertIn(f"the parameter {PARAM} cannot be read", flat)
        self.assertIn("AccessDeniedException", flat)
        self.assertIn("The stage is unchanged and no runner was installed.", flat)
        self.assertEqual(self.count_calls("s3api", "list-objects-v2"), 0, "no fallback to the run records")
        self.assert_nothing_changed(before)

    def test_d1383fix_records_under_keys_the_deploy_guard_does_not_read_name_nothing(self) -> None:
        self.stage_with_runs(RUN_A)
        for key in ("0/summary.json", "01/summary.json", "2/old/summary.json"):
            self.seed_object(TURNS + key, guard.summary(RUN_A, "1.76.0"), bucket=BUCKET)
        for key in ("1/transcript/latest.ndjson.gz", "1/transcript/00000000000.ndjson.gz", "2/transcript/000000000000.ndjson.gz"):
            self.seed_object(TURNS + key, guard.chunk("1.76.0"), bucket=BUCKET)
        before = self.marks()
        p = self.dry()
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("its worker protocol is not recorded, and no record of its worker names one", self.flat(p))
        self.assert_nothing_changed(before)

    def sixty_summaries(self, odd_turn: int) -> None:
        self.stage_with_runs(RUN_A)
        for turn in range(1, 61):
            self.seed_object(f"{TURNS}{turn}/summary.json", guard.summary(RUN_A, "1.80.0" if turn == odd_turn else "1.76.0"), bucket=BUCKET)

    def test_d1383fix_the_cap_of_50_summaries_takes_the_first_turns_in_numeric_order(self) -> None:
        # Turn 7 is among the first 50 turns in number, and after the first 50 keys in the order S3 lists them (1, 10 to 19, 2, 20 to 29, ... 5, 50 to 54).
        self.sixty_summaries(7)
        before = self.marks()
        p = self.dry()
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("the records of the workers of the runs on v40 name different protocols (1.76.0, 1.80.0)", self.flat(p))
        self.assert_nothing_changed(before)

    def test_d1383fix_a_summary_after_the_first_50_turns_in_number_is_not_read(self) -> None:
        # Turn 52 is among the first 50 keys S3 lists, and after the first 50 turns in number.
        self.sixty_summaries(52)
        before = self.marks()
        p = self.dry()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"run {RUN_A} is pinned to v40 (version 40, worker protocol 1.76.0)", self.plan(p))
        self.assert_nothing_changed(before)


if __name__ == "__main__":
    unittest.main()
