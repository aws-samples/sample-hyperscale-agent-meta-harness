"""`setup.sh --teardown` and the toolchain store of the packages stack (issue 1188).

The packages stack holds two buckets since issue 1188: the Go module store `hamh-<stage>-gomod-<account>` and the toolchain store `hamh-<stage>-toolchain-<account>`.
The toolchain store is versioned and has no Object Lock, so the teardown empties every version and delete marker of it with `scripts/setup/empty-bucket.sh`, without the
governance bypass that only the Go module store needs, before it deletes the packages stack. Its bucket policy lets only the stage operator (and the setup runner's role)
delete, as the Go module store's does, so the plan warns about it in the same way, and a bucket of that name that no stack lists but that carries the stage tags is emptied
and deleted after the stacks. The cases run the real `setup.sh` against the stand-in AWS CLI of setup_fake_aws.py (scenario `toolchain_store`); no AWS account is used.
"""

from __future__ import annotations

import re
import unittest

import setup_fake_aws
from setup_fake_aws import ACCOUNT
from test_setup_teardown_local import TEAR, TeardownBase

TOOLCHAIN = f"hamh-direct-toolchain-{ACCOUNT}"
GOMOD = f"hamh-direct-gomod-{ACCOUNT}"


class ToolchainStoreTeardownCase(TeardownBase):
    def filled(self, **more) -> int:
        """A deployed nine-stack stage whose packages stack lists a toolchain store that holds versions and delete markers (the stand-in's own objects of every stage
        bucket, two archives with their records and one delete marker). Returns how many entries it holds."""
        self.stage(toolchain_store=True, **more)
        w = self.open_world()
        w.seed_entries(TOOLCHAIN, 4, 1)
        w.save()
        n = self.entries(TOOLCHAIN)
        self.assertGreaterEqual(n, 5)
        return n

    def entries(self, bucket: str) -> int:
        return sum(len(vs) for vs in self.world()["versions"].get(bucket, {}).values())

    def test_the_store_is_emptied_before_the_packages_stack_without_the_governance_bypass(self) -> None:
        n = self.filled()
        p = self.tear()
        self.assertEqual(p.returncode, 0, self.out(p))
        t = self.position_of(["s3api", "delete-objects"], TOOLCHAIN)
        self.assertLess(t, self.position_of(["cloudformation", "delete-stack"], "hamh-direct-packages"))
        calls = self.normalized_calls()
        deletes = [c for c in calls if c[:2] == ["s3api", "delete-objects"] and TOOLCHAIN in c]
        self.assertTrue(deletes)
        for c in deletes:
            self.assertNotIn("--bypass-governance-retention", c, "the toolchain store has no Object Lock")
        self.assertTrue(any("--bypass-governance-retention" in c for c in calls if c[:2] == ["s3api", "delete-objects"] and GOMOD in c), "the Go module store keeps its bypass")
        self.assertRegex(p.stdout, rf"(?m)^\s*emptied {re.escape(TOOLCHAIN)}: {n} versions and delete markers$")
        w = self.world()
        self.assertNotIn(TOOLCHAIN, w["versions"])
        self.assertNotIn(TOOLCHAIN, w.get("buckets", {}))
        self.assertEqual(self.stacks_left(), [])
        self.assertIn("TEARDOWN-INVENTORY 0", p.stdout + p.stderr)

    def test_another_identity_is_warned_in_the_plan_and_the_store_keeps_the_packages_stack(self) -> None:
        n = self.filled(arn=f"arn:aws:sts::{ACCOUNT}:assumed-role/SomebodyElse/session-1", operator=["user", "setup-test"])
        plan = self.run_full(*TEAR, "--dry-run")
        self.assertEqual(plan.returncode, 0, self.out(plan))
        flat = " ".join(plan.stdout.split())
        self.assertIn("toolchain store", flat)
        self.assertIn(f"aws s3api delete-bucket-policy --bucket {TOOLCHAIN}", flat)
        self.assertIn("user/setup-test", flat)
        p = self.tear()
        self.assertEqual(p.returncode, 8, self.out(p))
        self.assertIn(f"could not empty the bucket {TOOLCHAIN}", p.stdout)
        self.assertIn("The toolchain store permits object deletion by the setup identity (user/setup-test)", " ".join(p.stdout.split()))
        self.assertIn("hamh-direct-packages", self.stacks_left())
        self.assertEqual(self.entries(TOOLCHAIN), n, "a refused delete removes nothing")

    def test_a_store_that_no_stack_lists_but_that_carries_the_stage_tags_is_emptied_and_deleted(self) -> None:
        self.set_scenario(bootstrap_present=True)
        w = self.open_world()
        w.seed_entries(TOOLCHAIN, 3, 2)
        w.w.setdefault("bucket_tags", {})[TOOLCHAIN] = dict(setup_fake_aws.PROJECT_TAGS)
        w.save()
        plan = self.run_full(*TEAR, "--dry-run")
        self.assertEqual(plan.returncode, 0, self.out(plan))
        self.assertIn(f"bucket {TOOLCHAIN} carries the stage tags and no stack lists it", plan.stdout)
        p = self.tear()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertRegex(p.stdout, rf"(?m)^\s*emptied {re.escape(TOOLCHAIN)}: 5 versions and delete markers$")
        self.assertFalse(self.open_world().bucket_exists(TOOLCHAIN))
        # the read-back after the deletes names the store among the stage buckets it checked
        self.assertIn("hamh-direct-toolchain-<account>", " ".join(p.stdout.split()))

    def test_a_store_of_that_name_without_the_stage_tags_is_never_touched(self) -> None:
        self.set_scenario(bootstrap_present=True)
        w = self.open_world()
        w.seed_entries(TOOLCHAIN, 2, 0)
        w.w.setdefault("bucket_tags", {})[TOOLCHAIN] = {"project": "somebody-else"}
        w.save()
        p = self.tear()
        self.assertEqual(self.entries(TOOLCHAIN), 2, self.out(p))
        self.assertFalse([c for c in self.normalized_calls() if c[:2] == ["s3api", "delete-objects"] and TOOLCHAIN in c])


if __name__ == "__main__":
    unittest.main()
