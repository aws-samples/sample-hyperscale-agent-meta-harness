"""Issue 1317, setup's half (setup.sh, scripts/setup/preflight.sh and scripts/lib/stage-settings.tsv): `./setup.sh --update` takes the stage setting `HAMH_RUNTIME_PLATFORM` from the shell and hands it to the build of the runner route in the
one form the deploy records (V1 or V2 in upper case), and refuses any other word before anything is created, naming the setting. Runs the real `setup.sh` from a
stand-in checkout against the stand-in AWS CLI, with the settings registry of this checkout, as the other `test_setup_*` suites do. What the deploy then builds is
held by test_setup_i1317_runtime_platform.py.
"""

from __future__ import annotations

import base64
import unittest

from test_setup_update_scenarios import REAL_REGISTRY, SETTINGS_PARAM, ScenarioBase

NAME = "HAMH_RUNTIME_PLATFORM"


class SetupPassesTheSettingCase(ScenarioBase):
    def release_stage(self) -> None:
        self.set_scenario(nine_stacks=True)
        self.with_registry(REAL_REGISTRY.read_text())
        self.deployed()
        self.assertIn(SETTINGS_PARAM, self.world()["params"], "TRIGGER PRESENT: the deploy wrote the stage's record")

    def last_start(self) -> dict:
        return self.start_build_env(self.count_calls("codebuild", "start-build") - 1)

    def test_i1317_an_update_hands_the_setting_to_the_build_in_upper_case(self) -> None:
        self.release_stage()
        p = self.run_full(*self.UPDATE, **{NAME: " v2 "})
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"{NAME}=V2 (explicit", self.plan(p))
        self.assertEqual(base64.b64decode(self.last_start()["SETUP_EXPLICIT_SETTINGS"]).decode(), f"{NAME}=V2\n")

    def test_i1317_an_update_refuses_another_word_before_anything_is_created(self) -> None:
        self.release_stage()
        before = len(self.mutations())
        p = self.run_full(*self.UPDATE, **{NAME: "V3"})
        self.assertEqual(p.returncode, 2, self.out(p))
        self.assertIn(NAME, " ".join(p.stderr.split()))
        self.assertEqual(len(self.mutations()), before, "nothing is created or changed")


if __name__ == "__main__":
    unittest.main()
