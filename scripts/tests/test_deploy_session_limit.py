"""Issue 781: the deploy engine, `scripts/lib/deploy.py`, says and records the stage's session limit, `HAMH_SLICE_DEADLINE_S`.

The setting shortens the prompt deadline of every session of every run of the stage, and the stage does not keep it: a deploy without it returns
every session to the full limit. What these cases hold, on the fakes of `test_deploy.py` through `SettingsBase` of `test_setup_deploy_settings.py`:
- one `deploy: session limit ...` line after the settings are resolved, which names the limit this deploy gives, the live run-session function's value and
  what the deploy changes;
- a reminder line before the pass line of a deploy that leaves the limit shortened;
- the deploy record's `inputs.sliceDeadlineS` {setting, seconds, previous, change, stageKind}.
They prove the engine on its fakes, not a real function's environment: `infra/test/unkept-settings.test.ts` holds the template the CDK app synthesizes.
"""

from __future__ import annotations

import json
import unittest

import test_setup_deploy_settings as ds

SLICE = "HAMH_SLICE_DEADLINE_S"


class SessionLimitCase(ds.SettingsBase):
    def limit_lines(self, proc) -> list:
        return [ln for ln in proc.stdout.splitlines() if ln.startswith("deploy: session limit ")]

    def reminder(self, proc) -> list:
        return [ln for ln in proc.stdout.splitlines() if ln.startswith("deploy: stage direct runs a shortened session limit")]

    def limit_record(self) -> dict:
        found = sorted(self.records.glob("*-deploy-direct-*.json"), key=lambda p: p.stat().st_mtime_ns)
        self.assertTrue(found)
        return json.loads(found[-1].read_text())["inputs"]["sliceDeadlineS"]

    def test_a_shortened_limit_is_said_recorded_and_removed_by_the_next_deploy_without_it(self) -> None:
        first = self.ok()
        self.assertEqual(self.limit_lines(first), [f"deploy: session limit full ({SLICE} not set); the stage has no run-session function yet"])
        self.assertEqual(self.limit_record(), {"setting": None, "seconds": None, "previous": None, "change": False, "stageKind": "test"})
        proc = self.ok(**{SLICE: "600"})
        shortens = (f"deploy: session limit 600 s ({SLICE}=600): every session of every run of the stage ends its prompt after 600 s, not the full limit; "
                    f"the live run-session function has no {SLICE}, so this deploy SHORTENS it (the stage does not keep it: a deploy without {SLICE} "
                    "returns the full limit)")
        self.assertEqual(self.limit_lines(proc), [shortens])
        self.assertEqual(self.limit_record(), {"setting": "600", "seconds": 600, "previous": None, "change": True, "stageKind": "test"})
        reminder = (f"deploy: stage direct runs a shortened session limit of 600 s ({SLICE}=600); deploy without {SLICE} to "
                    "return to the full limit before the release gate or the 8-hour resume proof")
        self.assertEqual(self.reminder(proc), [reminder])
        lines = proc.stdout.splitlines()
        self.assertLess(lines.index(self.reminder(proc)[0]), next(i for i, ln in enumerate(lines) if ln.startswith("DEPLOY-PASS")))
        again = self.ok(**{SLICE: "300"})
        changes = (f"deploy: session limit 300 s ({SLICE}=300): every session of every run of the stage ends its prompt after 300 s, not the full limit; "
                   f"the live run-session function has {SLICE}=600, so this deploy CHANGES it (the stage does not keep it: a deploy without {SLICE} "
                   "returns the full limit)")
        self.assertEqual(self.limit_lines(again), [changes])
        self.assertEqual(self.limit_record(), {"setting": "300", "seconds": 300, "previous": 600, "change": True, "stageKind": "test"})
        off = self.ok()
        self.assertEqual(self.limit_lines(off), [
            f"deploy: session limit full ({SLICE} not set); the live run-session function has {SLICE}=300, so this deploy REMOVES the shortened limit"])
        self.assertEqual(self.limit_record(), {"setting": None, "seconds": None, "previous": 300, "change": True, "stageKind": "test"})
        self.assertEqual(self.reminder(off), [])
        plain = self.ok()
        self.assertEqual(self.limit_lines(plain), [f"deploy: session limit full ({SLICE} not set); the live run-session function has none"])
        self.assertEqual(self.limit_record(), {"setting": None, "seconds": None, "previous": None, "change": False, "stageKind": "test"})

    def test_the_same_limit_again_is_no_change_and_default_is_the_full_limit(self) -> None:
        self.ok(**{SLICE: "600"})
        same = self.ok(**{SLICE: "600"})
        self.assertEqual(self.limit_record(), {"setting": "600", "seconds": 600, "previous": 600, "change": False, "stageKind": "test"})
        self.assertIn(f"the live run-session function has {SLICE}=600, so this deploy does not change it", self.limit_lines(same)[0])
        back = self.ok(**{SLICE: "default"})
        self.assertEqual(self.limit_lines(back), [
            f"deploy: session limit full ({SLICE}=default); the live run-session function has {SLICE}=600, so this deploy REMOVES the shortened limit"])
        self.assertEqual(self.limit_record(), {"setting": "default", "seconds": None, "previous": 600, "change": True, "stageKind": "test"})


if __name__ == "__main__":
    unittest.main()
