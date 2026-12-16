"""Issue 1383: the setup runner's role reads the records a run's worker wrote, which the deploy guard of `--allow-active-runs` reads to learn the protocol of a
worker runtime version, and nothing more.

The deploy inside the runner lists `runs/<run>/agents/direct/turns/` (s3:ListBucket on the stage bucket, which `StageBucketList` already allows) and downloads
each `summary.json` and the first transcript chunk there (s3:GetObject). The role gets s3:GetObject on that part of each run's folder alone: no write under
`runs/`, and no read of a run's bundle, uploads or evidence. The data key is reached through S3 by `StageDataKeyThroughS3`, as for every read of the bucket.
"""

from __future__ import annotations

import unittest

import setup_runner_support as sup

POLICY = sup.policy() if sup.POLICY_PATH.is_file() else {}
BUCKET = "arn:{partition}:s3:::hamh-direct-harness-{account}"
RUN = "01K5RUNAAAAAAAAAAAAAAAAAAA"
TURNS = f"{BUCKET}/runs/{RUN}/agents/direct/turns"


class RunnerReadsRunRecordsCase(unittest.TestCase):
    def allowed(self, action: str, resource: str) -> bool:
        return (sup.is_allowed_on(POLICY["statements"], action, resource, {})
                and sup.is_allowed_on(POLICY["boundary"], action, resource, {}))

    def test_i1383_the_runner_reads_the_summary_and_the_transcript_chunks_of_a_runs_worker(self) -> None:
        for key in ("1/summary.json", "3/summary.json", "1/transcript/000000000000.ndjson.gz"):
            with self.subTest(key=key):
                self.assertTrue(self.allowed("s3:GetObject", f"{TURNS}/{key}"), key)
        self.assertTrue(self.allowed("s3:ListBucket", BUCKET), "the listing of the run's turns")

    def test_i1383_the_runner_writes_nothing_under_runs_and_reads_nothing_else_of_a_run(self) -> None:
        for key in (f"{TURNS}/1/summary.json", f"{BUCKET}/runs/{RUN}/evidence/direct.json"):
            self.assertFalse(sup.is_allowed_on(POLICY["statements"], "s3:PutObject", key, {}), key)
        for key in (f"{BUCKET}/runs/{RUN}/evidence/direct.json", f"{BUCKET}/runs/{RUN}/uploads/a.txt", f"{BUCKET}/runs/{RUN}/slices/1.json"):
            self.assertFalse(sup.is_allowed_on(POLICY["statements"], "s3:GetObject", key, {}), key)


if __name__ == "__main__":
    unittest.main()
