"""Issue 1418: the deploy engine (`scripts/lib/deploy.py`) follows the stage's runtime size, the stage setting HAMH_RUNTIME_SIZE: the V2 resource configuration
(`resourceConfigurations: [{"minimumMemoryInMiB": n}]`) of the microVM worker runtime. A size is sent only when the setting names one (1024, 2048, 4096 or 8192);
unset, `default` and `none` send none (AgentCore's default session of 2 vCPU and 8 GB), on V1 and V2 alike.

What these cases hold, on the fakes of `test_deploy.py` (no AWS):
- the runtime check after the deploy reads the resource configuration of the version the live endpoint serves (GetAgentRuntime) and wants the stage's size, as it
  wants the platform (`size=none` when no size is set, `size=4096` when it is); a live version of another size fails the deploy with one sentence that names both
  values, before any digest is written;
- the live reader of the setting reads the same field;
- a size on V1 is refused before any stack changes (`DEPLOY-REFUSED reason=runtime-size`), and a value outside the list is a usage error;
- a size change makes a new runtime version: the deploy says so and asks the deploy guard before the Lambda build; the record holds `inputs.runtimeSize`.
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
NAME = "HAMH_RUNTIME_SIZE"
LINE = f"deploy: runtime {RID} live=3 vpc=ok platform=V2 requireMMDSV2=true AGENTD_ENGINE_SANDBOX=uid"


class SizeCase(td.DeployCase):
    def deploy(self, *args: str, **env: str):
        return self.run_deploy("--stage", "direct", *args, DEPLOY_RUNTIME_POLL_S="0", **env)

    def record(self) -> dict:
        found = sorted(self.records.glob("*-deploy-direct-*.json"), key=lambda p: p.stat().st_mtime_ns)
        self.assertTrue(found)
        return json.loads(found[-1].read_text())

    def runtime(self) -> dict:
        return json.loads((self.state / f"runtime-{RID}").read_text())

    def builds(self) -> int:
        return len([c for c in self.log("cargo") if c[:2] == ["lambda", "build"]])

    def test_i1418_a_v2_stage_that_names_no_size_sends_none_and_the_check_prints_it(self) -> None:
        for env in ({}, {NAME: "default"}, {NAME: "none"}):
            with self.subTest(env=env):
                self.setUp()
                proc = self.deploy(HAMH_RUNTIME_PLATFORM="V2", **env)
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertNotIn("resourceConfigurations", self.runtime(), "the fake CDK app sent no size")
                self.assertIn(f"{LINE} size=none", proc.stdout)
                self.assertEqual(self.record()["inputs"]["runtimeSize"], {"size": "none", "previous": None, "change": False})

    def test_i1418_a_set_size_reaches_the_runtime_and_the_check(self) -> None:
        for size in ("1024", "2048", "4096", "8192"):
            with self.subTest(size=size):
                self.setUp()
                proc = self.deploy(HAMH_RUNTIME_PLATFORM="V2", HAMH_RUNTIME_SIZE=size)
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                self.assertEqual(self.runtime().get("resourceConfigurations"), [{"minimumMemoryInMiB": int(size)}])
                self.assertIn(f"{LINE} size={size}", proc.stdout)
                self.assertIn(f"DEPLOY-SETTING {NAME}={size} source=explicit", proc.stdout)

    def test_i1418_a_v1_stage_sends_no_size_and_prints_none(self) -> None:
        proc = self.deploy()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertNotIn("resourceConfigurations", self.runtime())
        self.assertIn(f"deploy: runtime {RID} live=3 vpc=ok platform=V1 requireMMDSV2=true AGENTD_ENGINE_SANDBOX=uid size=none", proc.stdout)
        self.assertEqual(self.record()["inputs"]["runtimeSize"], {"size": "none", "previous": None, "change": False})

    def test_i1418_a_live_runtime_of_another_size_fails_with_one_sentence_naming_both_and_writes_no_digest(self) -> None:
        for env, live, want in (({"HAMH_RUNTIME_PLATFORM": "V2"}, "8192", "none"), ({"HAMH_RUNTIME_PLATFORM": "V2", NAME: "4096"}, "2048", "4096"),
                                ({"HAMH_RUNTIME_PLATFORM": "V2", NAME: "8192"}, "none", "8192"), ({}, "1024", "none")):
            with self.subTest(env=env, live=live):
                self.setUp()
                proc = self.deploy(FAKE_RUNTIME_SIZE=live, **env)
                self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
                self.assertEqual(self.last(proc), f"DEPLOY-FAIL runtime-flags {RID} runs the size {live}, but the stage's {NAME} is {want}.")
                self.assertEqual(self.digests_written(), {})

    def test_i1418_a_size_on_v1_is_refused_before_any_stack_changes(self) -> None:
        for env in ({NAME: "4096"}, {"HAMH_RUNTIME_PLATFORM": "V1", NAME: "8192"}):
            with self.subTest(env=env):
                self.setUp()
                proc = self.deploy(**env)
                self.assert_refused(proc, "runtime-size", f"{NAME}={env[NAME]} needs the runtime platform V2")
                self.assertEqual(self.deploys(), [], "no stack changed")

    def test_i1418_a_sized_v2_stage_goes_back_to_v1_only_with_the_size_set_to_none(self) -> None:
        # The settings record keeps the size, so the platform rollback alone meets the refusal of a size on V1; the refusal names the way out.
        self.assertEqual(self.deploy(HAMH_RUNTIME_PLATFORM="V2", HAMH_RUNTIME_SIZE="4096").returncode, 0)
        alone = self.deploy(HAMH_RUNTIME_PLATFORM="V1")
        line = self.assert_refused(alone, "runtime-size", f"{NAME}=4096 needs the runtime platform V2")
        self.assertIn(f"{NAME}=none", line)
        back = self.deploy(HAMH_RUNTIME_PLATFORM="V1", HAMH_RUNTIME_SIZE="none")
        self.assertEqual(back.returncode, 0, back.stdout + back.stderr)
        self.assertNotIn("resourceConfigurations", self.runtime())
        self.assertIn("platform=V1 requireMMDSV2=true AGENTD_ENGINE_SANDBOX=uid size=none", back.stdout)

    def test_i1418_print_settings_refuses_a_size_on_v1_as_the_deploy_does_and_writes_nothing(self) -> None:
        # --print-settings raises the refusals a deploy raises (deploy.py `print_settings`), so a size on V1 is refused there too, before any write.
        proc = self.deploy("--print-settings", HAMH_RUNTIME_SIZE="4096")
        self.assert_refused(proc, "runtime-size", f"{NAME}=4096 needs the runtime platform V2")
        self.assertEqual(self.deploys(), [], "no stack changed")
        self.assertEqual(self.ssm(), {}, "nothing written")
        ok = self.deploy("--print-settings", HAMH_RUNTIME_PLATFORM="V2", HAMH_RUNTIME_SIZE="4096")
        self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
        self.assertIn(f"DEPLOY-SETTING {NAME}=4096 source=explicit", ok.stdout)

    def test_i1418_a_value_outside_the_list_is_a_usage_error_that_names_the_setting(self) -> None:
        for bad in ("3000", "16384", "08192", "NONE", "8 GB"):
            with self.subTest(bad=bad):
                proc = self.deploy(HAMH_RUNTIME_PLATFORM="V2", HAMH_RUNTIME_SIZE=bad)
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                self.assertIn(f'{NAME}="{bad}" is not a value of this setting', proc.stdout + proc.stderr)

    def test_i1418_a_size_change_meets_the_guard_before_the_lambda_build(self) -> None:
        first = self.deploy(HAMH_RUNTIME_PLATFORM="V2")
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        self.running("01K5RUNA")
        builds = self.builds()
        proc = self.deploy(HAMH_RUNTIME_SIZE="4096")
        self.assert_refused(proc, "guard", "1 running run(s)")
        self.assertEqual(self.builds(), builds, "no build")
        self.assertIn(f"deploy: runtime size 4096 ({NAME}=4096); the live worker runtime runs none, so this deploy CHANGES it and makes a new runtime version",
                      proc.stdout)

    def test_i1418_the_record_keeps_the_size_and_an_update_without_it_keeps_it(self) -> None:
        self.assertEqual(self.deploy(HAMH_RUNTIME_PLATFORM="V2", HAMH_RUNTIME_SIZE="2048").returncode, 0)
        proc = self.deploy()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn(f"DEPLOY-SETTING {NAME}=2048 source=kept", proc.stdout)
        self.assertIn(f"deploy: runtime size 2048 ({NAME} not set, kept from the stage's settings record); the live worker runtime runs 2048, so this deploy "
                      "does not change it", proc.stdout)
        self.assertEqual(self.runtime().get("resourceConfigurations"), [{"minimumMemoryInMiB": 2048}])
        self.assertIn(f"{LINE} size=2048", proc.stdout)


# SizeCase borrows the fakes and helpers of test_deploy.DeployCase, not its cases: test_deploy.py runs those.
for _name in [n for n in dir(td.DeployCase) if n.startswith("test")]:
    setattr(SizeCase, _name, None)


class LiveReaderCase(unittest.TestCase):
    """The live reader of HAMH_RUNTIME_SIZE reads the resource configuration of the version the live endpoint serves. The answers are stand-ins; no AWS."""

    def reader(self, runtime: dict | None):
        d = object.__new__(deploy.Deployer)
        d.prefix, d.stage = "hamh-direct", "direct"
        d._current_runtimes = {} if runtime is None else {deploy.WORKER_IMAGE.runtime: runtime}
        return d.live_setting(NAME)

    def test_i1418_the_live_reader_reads_the_size_of_the_live_version(self) -> None:
        self.assertEqual(self.reader({"platformVersion": "V2", "resourceConfigurations": [{"minimumMemoryInMiB": 4096}]}), "4096")
        self.assertEqual(self.reader({"platformVersion": "V2", "resourceConfigurations": []}), "none")
        self.assertEqual(self.reader({"platformVersion": "V2"}), "none")
        self.assertEqual(self.reader({"platformVersion": "V1"}), "none")
        self.assertIsNone(self.reader(None), "a stage without a runtime holds none")

    def test_i1418_the_size_of_a_live_answer_is_none_or_its_one_entry(self) -> None:
        self.assertEqual(deploy.runtime_size_of({}), "none")
        self.assertEqual(deploy.runtime_size_of({"resourceConfigurations": [{"minimumMemoryInMiB": 1024}]}), "1024")
        self.assertEqual(deploy.runtime_size_of({"resourceConfigurations": [{"minimumMemoryInMiB": 1024}, {"minimumMemoryInMiB": 2048}]}), "1024,2048")


if __name__ == "__main__":
    unittest.main()
