"""The stage settings that no settings record keeps: `HAMH_SLICE_DEADLINE_S` and `HAMH_TEST_STORAGE_REFUSAL`, the rows of
scripts/lib/stage-settings.tsv with KEPT `no`.

Setup reads from the deployed templates whether the stage runs such a setting (`pf_unkept_read` of scripts/setup/preflight.sh): one
`cloudformation get-template` of the stack that holds it, the type of the resource and the one property. The reader answers `unknown` when the read
fails or the template holds no such resource, never `off`. `./setup.sh --status` and `./setup.sh --doctor` name a setting that is on and a read that
could not tell. An update that would deploy nothing deploys when the stage runs such a setting that this run does not export, and its plan says
`<value> -> off`. The table of where the stage shows each setting is infra/test/fixtures/unkept-settings.json; infra/test/unkept-settings.test.ts holds
it to the templates the CDK app synthesizes, and the stand-in AWS CLI serves its resources. These cases show what setup reads and decides on the
stand-in AWS; a real stage's templates are held by the CDK half only.
"""

from __future__ import annotations

import json
import re
import subprocess  # nosec B404: the tests start bash with an argument list, never a shell string
import unittest
from pathlib import Path

from setup_waits import limit
from test_setup_update_scenarios import REAL_REGISTRY, ScenarioBase

REPO = Path(__file__).resolve().parents[2]
TABLE = json.loads((REPO / "infra" / "test" / "fixtures" / "unkept-settings.json").read_text())["settings"]
SETTINGS_PARAM = "/hamh/direct/settings"
SLICE = "HAMH_SLICE_DEADLINE_S"
SWITCH = "HAMH_TEST_STORAGE_REFUSAL"
UNKNOWN = "setup could not tell whether the stage runs it"


def registry_unkept() -> list:
    rows = [ln.split("|", 2) for ln in REAL_REGISTRY.read_text().splitlines() if re.match(r"^[A-Z][A-Z0-9_]*\|", ln)]
    return [r[0] for r in rows if r[1] == "no"]


class TableCase(unittest.TestCase):
    """The reader of setup, the registry and the shared table name the same settings in the same places."""

    def shell_rows(self) -> list:
        driver = '. "$1/lib.sh"; . "$1/preflight.sh"; printf "%s\\n" "$PF_UNKEPT_READERS"'
        p = subprocess.run(["bash", "-c", driver, "driver", str(REPO / "scripts" / "setup")], capture_output=True, text=True, timeout=limit(60))  # nosec B603: bash with an argument list, the script is fixed text; B607: bash from PATH
        self.assertEqual(p.returncode, 0, p.stderr)
        return [ln.split("|") for ln in p.stdout.splitlines() if ln.strip()]

    def test_every_row_the_stage_does_not_keep_has_one_reader_and_one_row_of_the_table(self) -> None:
        self.assertEqual(sorted(registry_unkept()), sorted(TABLE))
        rows = self.shell_rows()
        self.assertEqual(sorted(r[0] for r in rows), sorted(TABLE))
        for name, stack, resource, rtype, path, word, on_value in rows:
            with self.subTest(setting=name):
                t = TABLE[name]
                self.assertEqual((stack, resource, rtype, path, word), (t["stack"], t["resource"], t["type"], ".".join(t["path"]), t["word"]))
                # a row whose word is not the value itself names the one value of the property that means its word
                self.assertEqual(on_value, "" if t["word"] == "value" else t["value"])


class UnkeptBase(ScenarioBase):
    STATUS = ("--status", "--profile", "work", "--region", "us-east-1")
    DOCTOR = ("--doctor", "--profile", "work", "--region", "us-east-1")
    DRY = ("--update", "--profile", "work", "--region", "us-east-1", "--dry-run")

    def a_stage(self) -> None:
        """A stage of nine stacks that a full setup of this checkout's registry deployed, of the kind test, running no unkept setting."""
        self.set_scenario(nine_stacks=True)
        self.with_registry(REAL_REGISTRY.read_text())
        self.deployed()
        self.keep_kind()

    def keep_kind(self) -> None:
        w = self.open_world()
        lines = [ln for ln in w.w["params"][SETTINGS_PARAM].splitlines() if not ln.startswith("set.HAMH_STAGE_KIND=")]
        w.w["params"][SETTINGS_PARAM] = "\n".join([*lines, "set.HAMH_STAGE_KIND=test"])
        w.save()

    def runs(self, **settings: str) -> None:
        """The stage runs these unkept settings (its deployed templates hold them), as an earlier deploy that was given them left it."""
        w = self.open_world()
        w.w["unkept"] = dict(settings)
        w.save()

    def unkept_reads(self, since: int = 0) -> list:
        marks = tuple(f"Resources.{t['resource']}." for t in TABLE.values())
        return [c for c in self.normalized_calls()[since:] if c[:2] == ["cloudformation", "get-template"] and any(m in a for m in marks for a in c)]

    def last_start(self) -> dict:
        return self.start_build_env(self.count_calls("codebuild", "start-build") - 1)

    def deploys(self) -> int:
        return self.world().get("n_deploys", 0)

    def flat_out(self, p) -> str:
        return " ".join(p.stdout.split())


class StatusDoctorCase(UnkeptBase):
    def test_status_names_each_setting_the_stage_runs_and_does_not_keep(self) -> None:
        self.a_stage()
        p = self.run_full(*self.STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn(SLICE, p.stdout, "a setting the stage does not run has no line")
        self.assertNotIn(SWITCH, p.stdout)
        self.assertEqual(len(self.unkept_reads()), 2, "one read of a deployed template for each setting")
        self.runs(**{SLICE: "600", SWITCH: "on"})
        before = len(self.mutations())
        p = self.run_full(*self.STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        flat = self.flat_out(p)
        for name, value in ((SLICE, "600"), (SWITCH, "on")):
            self.assertIn(f"setting: {name}={value} (the stage runs it and does not keep it: the next ./setup.sh --update without it takes it off)", flat)
        self.assertEqual(len(self.mutations()), before, "the status only reads")

    def test_doctor_warns_of_each_setting_the_stage_runs_and_does_not_keep(self) -> None:
        self.a_stage()
        p = self.run_full(*self.DOCTOR)
        self.assertNotRegex(p.stdout, r"(?m)^WARN setting ")
        self.runs(**{SWITCH: "on"})
        q = self.run_full(*self.DOCTOR)
        self.assertEqual(q.returncode, p.returncode, "a setting that is on changes no exit code of the doctor")
        p = q
        self.assertRegex(p.stdout, rf"(?m)^WARN setting {SWITCH}=on: the stage runs it and does not keep it; the next \./setup\.sh --update without it takes it off$")
        self.assertNotIn(SLICE, p.stdout)
        self.assertNotRegex(p.stdout, r"(?m)^FAIL setting", "a setting that is on is no failed check")

    def test_a_template_without_the_resource_is_unknown_never_off(self) -> None:
        """A query that misses in the template answers unknown, so a setting cannot stay on unseen."""
        self.a_stage()
        self.runs(**{SLICE: "600", SWITCH: "on"})
        self.set_scenario(unkept_template="no-resource")
        p = self.run_full(*self.STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        flat = self.flat_out(p)
        self.assertIn(f"setting: {SLICE}: {UNKNOWN} (the deployed template of the stack hamh-direct-orchestration holds no resource RunSessionFunction "
                      "of the type AWS::Lambda::Function)", flat)
        self.assertIn(f"setting: {SWITCH}: {UNKNOWN} (the deployed template of the stack hamh-direct-runtimes holds no resource WorkerPython "
                      "of the type AWS::BedrockAgentCore::Runtime)", flat)
        d = self.run_full(*self.DOCTOR)
        self.assertRegex(d.stdout, rf"(?m)^WARN setting {SWITCH}: {UNKNOWN} \(the deployed template")

    def test_a_read_that_fails_is_unknown_and_says_why(self) -> None:
        self.a_stage()
        self.set_scenario(faults=[{"match": "cloudformation get-template --stack-name hamh-direct-orchestration", "exit": 254,
                                   "stderr": "An error occurred (AccessDenied) when calling the GetTemplate operation: not authorized"}])
        p = self.run_full(*self.STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"setting: {SLICE}: {UNKNOWN} (the deployed template of the stack hamh-direct-orchestration could not be read: "
                      "An error occurred (AccessDenied)", self.flat_out(p))
        self.assertNotIn(SWITCH, p.stdout)


class UpdateCase(UnkeptBase):
    def test_an_update_at_the_same_commit_deploys_to_take_a_setting_off_and_the_plan_says_so(self) -> None:
        self.a_stage()
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.last_start().get("SETUP_CLIENT_ONLY"), "1", "TRIGGER PRESENT: the stage runs this commit, so the update deploys nothing")
        for name, value in ((SLICE, "600"), (SWITCH, "on")):
            with self.subTest(setting=name):
                self.keep_kind()
                self.runs(**{name: value})
                dry = self.run_full(*self.DRY)
                self.assertEqual(dry.returncode, 0, self.out(dry))
                self.assertIn(f"setting: {name}: {value} -> off (the stage runs it and does not keep it: this update deploys without it, so it goes; "
                              f"export {name}={value} to keep it)", self.plan(dry))
                self.assertNotIn("the stage already runs this commit", dry.stdout)
                deploys = self.deploys()
                p = self.run_full(*self.UPDATE)
                self.assertEqual(p.returncode, 0, self.out(p))
                self.assertNotEqual(self.last_start().get("SETUP_CLIENT_ONLY"), "1", "the update deploys")
                self.assertEqual(self.deploys(), deploys + 1)
                self.assertEqual(self.world().get("unkept") or {}, {}, "the deploy without the word took it off")
                self.keep_kind()
                p = self.run_full(*self.UPDATE)
                self.assertEqual(self.last_start().get("SETUP_CLIENT_ONLY"), "1", self.out(p))

    def test_an_exported_value_names_no_change_to_off(self) -> None:
        self.a_stage()
        self.runs(**{SLICE: "600"})
        dry = self.run_full(*self.DRY, **{SLICE: "600"})
        self.assertEqual(dry.returncode, 0, self.out(dry))
        self.assertIn(f"setting: {SLICE}=600 (explicit: exported in this shell", self.plan(dry))
        self.assertNotIn("-> off", self.plan(dry))

    def test_an_unknown_read_keeps_the_shortcut_and_the_plan_says_so(self) -> None:
        self.a_stage()
        self.set_scenario(unkept_template="no-resource")
        dry = self.run_full(*self.DRY)
        self.assertEqual(dry.returncode, 0, self.out(dry))
        self.assertIn(f"setting: {SWITCH}: {UNKNOWN} (the deployed template of the stack hamh-direct-runtimes holds no resource WorkerPython of the type "
                      "AWS::BedrockAgentCore::Runtime); an update that deploys nothing leaves it as it is, and --force-deploy deploys without it", self.plan(dry))
        self.assertIn("the stage already runs this commit", dry.stdout)


if __name__ == "__main__":
    unittest.main()
