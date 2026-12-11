"""Issue 1247 part B: the look of setup goes on with active runs under `--allow-active-runs` (design "Tests that prove it", the last row; and
"What the guard's refusal becomes" of the design of issue 1247).

The look for active runs of an update (`full_runs_gate`, and `pf_image_refuse` of scripts/setup/preflight.sh for an update that needs a new worker image)
ends a plain update with exit 7 while runs are active, and that stays so until the maintainers' live check of the design: the default's flip is a later
change. With `--allow-active-runs` the look reports the runs and the update goes on, a new worker image included: the deploy guard decides, under the
rule of that option, which setup hands it as the line `active=yes` of the deploy lock it holds (scripts/setup/runner.sh `rn_lock_value`, read by
scripts/lib/deploy.py `take_lock`). The rows run `setup.sh` from a stand-in checkout against the stand-in AWS CLI, as test_setup_update_scenarios.py does.
"""

from __future__ import annotations

import unittest

from test_setup_update_guard import RUNS
from test_setup_update_scenarios import ScenarioBase

PIN = "# image key pin\n{}\n"
LOCK_TOML = '[cline]\ntag = "cli-v3.0.71"\nbinarySha256 = "{}"\n\n[opencode]\nbinarySha256 = "{}"\n'


class ActiveRunsGoOnCase(ScenarioBase):
    def with_new_image(self) -> None:
        """A stage that runs one worker image, a checkout whose commit needs another, and two runs that work."""
        self.write_commit({"engine/policy/image-key.pin": PIN.format("a" * 64), "engine/lock.toml": LOCK_TOML.format("b" * 64, "c" * 64)}, "pins")
        self.seed_record(commit=self.deployed())
        self.write_commit({"engine/policy/image-key.pin": PIN.format("d" * 64)}, "another image")
        self.set_scenario(executions={"hamh-direct-run": RUNS})

    def lock_writes(self) -> list:
        return list(self.world().get("lock_writes", []))

    def test_i1247_an_update_that_needs_a_new_worker_image_goes_on_with_active_runs_under_the_option(self) -> None:
        self.with_new_image()
        writes = len(self.lock_writes())
        p = self.run_full(*self.UPDATE, "--allow-active-runs")
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.count_calls("codebuild", "start-build"), 2, "the build of the full setup and the build of the update")
        texts = self.lock_writes()[writes:]
        self.assertTrue(texts, "the update wrote its lock")
        for n, text in enumerate(texts):
            self.assertIn("active=yes", text.splitlines(), f"write {n} of the lock carries the line the deploy reads: {text!r}")

    def test_i1247_a_plain_update_with_active_runs_is_still_refused_with_exit_7(self) -> None:
        self.with_new_image()
        before = len(self.mutations())
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 7, self.out(p))
        self.assertIn("2 running run(s) on hamh-direct-run pin the worker runtime: " + " ".join(RUNS), self.flat(p))
        self.assertEqual(len(self.mutations()), before, "the stage is unchanged")
        self.assertNotIn("active=yes", "\n".join(self.lock_writes()))


if __name__ == "__main__":
    unittest.main()
