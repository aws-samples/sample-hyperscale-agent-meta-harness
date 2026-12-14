"""Issue 1317: the stage setting `HAMH_RUNTIME_PLATFORM`, so `./setup.sh --update` chooses, keeps and rolls back the platform version of a stage's microVM
worker runtime without an edited account file.

What these cases hold, on the fakes of `test_deploy.py` through `SettingsBase` of `test_setup_deploy_settings.py` (no AWS):
- The registry row: kept, class free (a new platform makes a new runtime version, which meets the deploy guard; runs pin their version, so no running session is
  replaced), values V1 or V2 in any letter case, default V1 in `scripts/lib/stage-defaults.tsv` and in `infra/lib/config.ts`, and a
  variable of the CDK app (infra/lib/env.ts). The row of the rename's variable table is held by a test of its own, which the public export leaves out with that table.
- The deploy: the setting V2 on a V1 stage gives V2, and the `deploy: runtime platform` line says so; an update without the setting keeps V2, from the settings record or,
  on a stage without one, from the live worker runtime; V1 rolls back. A value outside V1 or V2 is refused before any AWS call and names the setting.
- Setup: the setting is the one way; `--runtime-platform` stays an unknown option (exit 2), and setup writes the value in the form the deploy records (V2).
"""

from __future__ import annotations

import json
import re
import subprocess  # nosec B404: the tests start bash with an argument list, never a shell string
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(REPO / "scripts" / "lib"))
sys.path.insert(0, str(HERE))
import test_setup_deploy_settings as ds  # noqa: E402
from setup_waits import limit  # noqa: E402

NAME = "HAMH_RUNTIME_PLATFORM"
RID = "hamh_direct_harness_worker_python-abc"


def registry_row() -> dict | None:
    return next((r for r in ds.registry_rows() if r["name"] == NAME), None)


class RegistryRowCase(unittest.TestCase):
    def test_i1317_the_registry_row_is_kept_free_and_takes_v1_or_v2_in_any_case(self) -> None:
        r = registry_row()
        self.assertIsNotNone(r, f"scripts/lib/stage-settings.tsv has a row {NAME}")
        self.assertEqual((r["kept"], r["change"]), ("yes", "free"))
        takes = ["V1", "V2", "v1", "v2"]
        refuses = ["", "V3", "V0", "1", "2", "V12", "VV2", " V2", "V2 ", "on", "default", "V1,V2", "v"]
        self.assertEqual([bool(re.fullmatch(r["pattern"], s)) for s in takes + refuses], [True] * len(takes) + [False] * len(refuses))
        sh = ds.bash(ds.BASH_MATCH, r["pattern"], stdin="".join(s + "\n" for s in takes + refuses)).split()
        self.assertEqual(sh, ["1"] * len(takes) + ["0"] * len(refuses), "bash and Python give the same answer")
        self.assertIn("V1", r["note"])
        self.assertIn("V2", r["note"])

    def test_i1317_the_default_is_v1_in_the_defaults_file_and_in_the_cdk_app(self) -> None:
        defaults = dict(ln.split("|", 1) for ln in (REPO / "scripts" / "lib" / "stage-defaults.tsv").read_text().splitlines()
                        if ln and not ln.startswith("#"))
        self.assertEqual(defaults.get(NAME), "V1")
        cfg = ds.ts("infra/lib/config.ts")
        self.assertEqual(ds.ts_words(ds.ts_const("DEFAULT_RUNTIME_PLATFORM", cfg)), ["V1"], "the CDK app's default is the same word")
        self.assertEqual(ds.ts_words(ds.ts_const("RUNTIME_PLATFORMS", cfg).split("]")[0]), ["V1", "V2"], "the CDK app takes the same two words")

    def test_i1317_the_cdk_app_reads_the_setting(self) -> None:
        # The row of the rename's variable table is held by a test of its own: the public export leaves that table out, and this file ships.
        self.assertRegex(ds.ts("infra/lib/env.ts"), r"\n  RUNTIME_PLATFORM: setting,", "a stage setting of the CDK app (lib/env.ts VARIABLES)")

    def test_i1317_the_deploy_and_setup_write_the_word_in_upper_case(self) -> None:
        import deploy  # noqa: PLC0415
        self.assertEqual(deploy.canonical(NAME, "v2"), "V2")
        self.assertEqual(deploy.canonical(NAME, "V1"), "V1")
        setup = REPO / "scripts" / "setup"
        for given, want in (("v2", "V2"), ("V1", "V1")):
            p = subprocess.run(["bash", "-c", '. "$1/lib.sh"; . "$1/preflight.sh"; pf_canonical "$2" "$3"', "driver", str(setup), NAME, given],  # nosec B603: bash with an argument list, the value is an argument and never part of the script; B607: bash looked up on PATH, as the scripts under test use it
                               capture_output=True, text=True, timeout=limit(60))
            self.assertEqual((p.returncode, p.stdout), (0, want), p.stderr)

    def test_i1317_guard_setup_takes_no_runtime_platform_option(self) -> None:
        # The stage setting is the one way to choose the platform, as for every stage setting: the option stays a usage error.
        p = subprocess.run(["bash", str(REPO / "setup.sh"), "--update", "--runtime-platform", "V2"], capture_output=True, text=True, timeout=limit(60),  # nosec B603: bash with an argument list; B607: bash looked up on PATH
                           cwd=str(REPO), stdin=subprocess.DEVNULL)
        self.assertEqual(p.returncode, 2, p.stdout + p.stderr)
        self.assertIn("unknown option: --runtime-platform", p.stderr)


class DeployCase(ds.SettingsBase):
    def platform_line(self, proc: subprocess.CompletedProcess) -> str:
        lines = [ln for ln in proc.stdout.splitlines() if ln.startswith("deploy: runtime platform ")]
        self.assertEqual(len(lines), 1, proc.stdout)
        return lines[0]

    def live_platform(self) -> str:
        return json.loads((self.state / f"runtime-{RID}").read_text())["platformVersion"]

    def test_i1317_guard_a_plain_update_of_a_v1_stage_stays_on_v1(self) -> None:
        self.ok()
        again = self.ok()
        self.assertIn("runtime platform V1", self.platform_line(again))
        self.assertIn("does not change it", self.platform_line(again))
        self.assertEqual(self.live_platform(), "V1")

    def test_i1317_the_setting_v2_on_a_v1_stage_switches_it_and_the_plan_says_so(self) -> None:
        self.ok()
        self.assertEqual(self.live_platform(), "V1")
        mark = self.mark()
        proc = self.ok(**{NAME: "v2"})
        self.assertEqual(self.settings(proc)[NAME], {"value": "V2", "source": "explicit", "old": "V1", "new": "V2", "class": "free"})
        self.assertEqual(self.platform_line(proc), f"deploy: runtime platform V2 ({NAME}=V2); the live worker runtime runs V1, so this deploy CHANGES it and makes a "
                                                   "new runtime version")
        self.assertTrue(all(c.get(NAME) == "V2" for c in self.cdk_calls(mark)), "every cdk call gets the word in upper case")
        self.assertEqual(self.live_platform(), "V2")
        self.assertIn("platform=V2", proc.stdout)
        self.assertEqual(self.record()[f"set.{NAME}"], "V2")

    def test_i1317_an_update_without_the_setting_keeps_v2_from_the_record_or_the_live_runtime(self) -> None:
        self.ok(**{NAME: "V2"})
        for with_record in (True, False):
            with self.subTest(record=with_record):
                if not with_record:
                    self.drop_record()
                mark = self.mark()
                again = self.ok()
                self.assert_kept(again, {NAME: "V2"}, "kept" if with_record else "live", mark)
                line = self.platform_line(again)
                self.assertTrue(line.startswith("deploy: runtime platform V2 ("), line)
                self.assertIn("so this deploy does not change it", line)
                self.assertEqual(self.live_platform(), "V2")

    def test_i1317_the_setting_v1_rolls_a_v2_stage_back(self) -> None:
        self.ok(**{NAME: "V2"})
        mark = self.mark()
        back = self.ok(**{NAME: "V1"})
        self.assertEqual(self.settings(back)[NAME], {"value": "V1", "source": "explicit", "old": "V2", "new": "V1", "class": "free"})
        self.assertEqual(self.platform_line(back), f"deploy: runtime platform V1 ({NAME}=V1); the live worker runtime runs V2, so this deploy CHANGES it and makes a "
                                                   "new runtime version")
        self.assertTrue(all(c.get(NAME) == "V1" for c in self.cdk_calls(mark)))
        self.assertEqual(self.live_platform(), "V1")
        # The record keeps V1, so the next update stays on V1.
        self.assertEqual(self.record()[f"set.{NAME}"], "V1")
        self.assertIn("does not change it", self.platform_line(self.ok()))
        self.assertEqual(self.live_platform(), "V1")

    def test_i1343_a_v1_retry_of_a_failed_v2_update_leaves_the_record_deployed_with_v1(self) -> None:
        # Issue 1343: a failed V2 update leaves the stage's record at status=deploying with set.HAMH_RUNTIME_PLATFORM=V2. A retry with V1
        # writes the record again: V1 and status=deployed at its end, never left at deploying.
        self.ok()
        failed = self.deploy(**{NAME: "V2"}, FAKE_RUNTIME_PENDING="1", FAKE_RUNTIME_ENDS="UPDATE_FAILED")
        self.assertEqual(failed.returncode, 1, failed.stdout + failed.stderr)
        self.assertEqual((self.record()["status"], self.record()[f"set.{NAME}"]), ("deploying", "V2"))
        retry = self.ok(**{NAME: "V1"})
        self.assertEqual((self.record()["status"], self.record()[f"set.{NAME}"]), ("deployed", "V1"))
        self.assertIn("settings record /hamh/direct/settings status=deployed", retry.stdout)

    def test_i1317_a_value_outside_v1_or_v2_is_refused_before_any_aws_call(self) -> None:
        for bad in ("V3", "2", "on", "V2,V1"):
            with self.subTest(bad=bad):
                proc = self.deploy(**{NAME: bad})
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                self.assertIn(NAME, proc.stderr)
                self.assertEqual(self.log("aws"), [], "no AWS call")


for _name in [n for n in dir(ds.SettingsBase) if n.startswith("test")]:
    setattr(DeployCase, _name, None)


if __name__ == "__main__":
    unittest.main()

