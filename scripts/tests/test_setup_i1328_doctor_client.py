"""Issue 1328: `./setup.sh --doctor` checks the client the stage was set up with and names the path of the client it ran.

A machine with two installs: an older client in the default prefix (`~/.local/bin/ham`) and the client a full setup installed with
`--prefix` in another folder. Before the fix the doctor ran the client of the default prefix, warned that the backend was newer than it and
did not say which client it ran. The client the doctor checks comes from, in this order: `--prefix`; the folder the receipt of this stage
records (`bindir`, written by the full setup); the first client on the PATH; the default prefix. One line `Client checked: <path> (<version>)`
comes before the client's own doctor lines.

The rows run `setup.sh` from a stand-in checkout against the stand-in AWS CLI of setup_fake_aws.py (FullBase), with stand-in clients
written from STUB_HAM that differ only in the version they print.
"""

from __future__ import annotations

import json
import re
import unittest
from pathlib import Path

from setup_full_support import FullBase
from test_setup_script import STUB_HAM

OLD = "5.54"
NEW = "5.65"
LOOP = 'for c in identity api catalog git-host allowlist; do echo "PASS $c ok"; done; fi'


def client_body(version: str) -> str:
    """STUB_HAM that prints `ham v<version>` for --version and the versions line the real client's doctor prints against a v5.65 backend."""
    body = STUB_HAM.replace('echo "ham v9.99"', f'echo "ham v{version}"')
    if version == NEW:
        versions = f"PASS versions ham v{version} | backend v{NEW}"
    else:
        versions = f"WARN versions ham v{version} | backend v{NEW}; backend newer than this ham"
    assert LOOP in body, "STUB_HAM changed: the doctor loop was not found"
    return body.replace(LOOP, LOOP[: -len("fi")] + f'echo "{versions}"; fi')


class I1328DoctorClientCase(FullBase):
    def setUp(self) -> None:
        super().setUp()
        self.set_scenario(stage_deployed=True, bootstrap_present=True)
        cfg = self.config_file()
        cfg.parent.mkdir(parents=True, exist_ok=True)
        cfg.write_text(f'apiEndpoint = "{self.ENDPOINT}"\nregion = "us-east-1"\nawsProfile = "work"\n')
        self.stage_bin = self.tmp / "client" / "bin"

    def put_client(self, folder: Path, version: str) -> Path:
        folder.mkdir(parents=True, exist_ok=True)
        return self.write_stub("ham", client_body(version), folder)

    def two_installs(self) -> tuple:
        """The older client in the default prefix and the stage's client in another prefix."""
        return self.put_client(self.prefix / "bin", OLD), self.put_client(self.stage_bin, NEW)

    def write_receipt(self, bindir: Path) -> None:
        """The receipt a full setup with --prefix leaves: it records the folder it installed the client in."""
        path = self.receipt_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"schema": "1", "account": self.ACCOUNT, "region": self.REGION, "stage": "direct", "state": "done", "bindir": str(bindir)}))

    def doctor(self, *extra: str, path_first: Path | None = None):
        env = {}
        if path_first is not None:
            env["PATH"] = f"{path_first}:{self.stub}:{self.sysbin}"
        return self.run_full("--doctor", "--profile", "work", "--region", "us-east-1", *extra, **env)

    def checked(self, p) -> str:
        m = re.search(r"(?m)^Client checked: (.+)$", p.stdout)
        self.assertIsNotNone(m, "the doctor names the client it ran:\n" + self.out(p))
        return m.group(1)

    def test_i1328_two_installs_the_receipt_names_the_stage_client_and_its_path_is_printed(self) -> None:
        _old, new = self.two_installs()
        self.write_receipt(self.stage_bin)
        p = self.doctor()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.checked(p), f"{new} (ham v{NEW})")
        self.assertIn(f"PASS versions ham v{NEW} | backend v{NEW}", p.stdout)
        self.assertNotIn(f"ham v{OLD}", p.stdout, "the older client of the default prefix is not the one checked")

    def test_i1328_two_installs_with_the_stage_client_first_on_path_checks_that_client(self) -> None:
        # the shell of the issue: the prefix client first on PATH, no receipt on this machine (a client-only setup keeps none)
        _old, new = self.two_installs()
        p = self.doctor(path_first=self.stage_bin)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.checked(p), f"{new} (ham v{NEW})")
        self.assertNotIn(f"WARN versions ham v{OLD}", p.stdout)

    def test_i1328_the_client_line_comes_before_the_clients_own_doctor_lines(self) -> None:
        self.two_installs()
        self.write_receipt(self.stage_bin)
        p = self.doctor()
        self.assertEqual(p.returncode, 0, self.out(p))
        lines = p.stdout.splitlines()
        at = next((i for i, line in enumerate(lines) if line.startswith("Client checked: ")), None)
        self.assertIsNotNone(at, "the doctor names the client it ran:\n" + self.out(p))
        doctor_at = next(i for i, line in enumerate(lines) if line.strip().startswith("PASS versions"))
        self.assertLess(at, doctor_at, self.out(p))

    def test_i1328_one_client_prints_its_path(self) -> None:
        self.ham_on_path()
        p = self.doctor()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.checked(p), f"{self.stub / 'ham'} (ham v9.99)")

    def test_i1328_one_client_in_the_default_prefix_prints_its_path(self) -> None:
        old = self.put_client(self.prefix / "bin", OLD)
        p = self.doctor()
        self.assertEqual(self.checked(p), f"{old} (ham v{OLD})")
        self.assertIn(f"WARN versions ham v{OLD}", p.stdout, "the warning is about the client that is named")

    def test_i1328_prefix_still_wins_over_the_receipt_and_the_path(self) -> None:
        old, _new = self.two_installs()
        self.write_receipt(self.stage_bin)
        p = self.doctor("--prefix", str(self.prefix), path_first=self.stage_bin)
        self.assertEqual(self.checked(p), f"{old} (ham v{OLD})")
        self.assertIn(f"WARN versions ham v{OLD}", p.stdout)
        self.assertNotIn(f"PASS versions ham v{NEW}", p.stdout)

    def test_i1328_a_receipt_folder_without_a_client_falls_back_to_the_path(self) -> None:
        _old, new = self.two_installs()
        self.write_receipt(self.tmp / "removed" / "bin")
        p = self.doctor(path_first=self.stage_bin)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.checked(p), f"{new} (ham v{NEW})")

    def test_i1328_the_receipt_wins_over_an_older_client_first_on_the_path(self) -> None:
        old, new = self.two_installs()
        self.write_receipt(self.stage_bin)
        p = self.doctor(path_first=old.parent)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.checked(p), f"{new} (ham v{NEW})")
        self.assertNotIn(f"WARN versions ham v{OLD}", p.stdout)

    def test_i1328_a_receipt_folder_whose_program_is_not_this_client_is_not_run(self) -> None:
        _old, new = self.two_installs()
        other = self.tmp / "other" / "bin"
        other.mkdir(parents=True)
        self.write_stub("ham", '#!/bin/sh\nprintf "%s\\n" "$*" >> "${STUB_LOG:?}/other.log"\necho "another program"\n', other)
        self.write_receipt(other)
        p = self.doctor(path_first=self.stage_bin)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertEqual(self.checked(p), f"{new} (ham v{NEW})")
        self.assertEqual(self.log_lines("other.log"), [], "a program of the client's name that is not this client is never run")

    def test_i1328_the_operator_tool_is_the_one_beside_the_checked_client(self) -> None:
        old, new = self.two_installs()
        self.write_stub("ham-admin", "#!/bin/sh\nexit 0\n", self.stage_bin)
        self.write_receipt(self.stage_bin)
        p = self.doctor()
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn(f"PASS operator-tool {self.stage_bin / 'ham-admin'} runs", p.stdout)
        self.assertNotIn(str(old.parent / "ham-admin"), p.stdout)

    def test_i1328_a_client_that_prints_no_version_is_named_with_that_fact(self) -> None:
        silent = self.put_client(self.stage_bin, NEW)
        silent.write_text(silent.read_text().replace(f'echo "ham v{NEW}"', ":"))
        self.write_receipt(self.stage_bin)
        p = self.doctor()
        self.assertEqual(self.checked(p), f"{silent} (it printed no version)")

    def status(self, *extra: str, path_first: Path | None = None):
        env = {}
        if path_first is not None:
            env["PATH"] = f"{path_first}:{self.stub}:{self.sysbin}"
        return self.run_full("--status", "--profile", "work", "--region", "us-east-1", *extra, **env)

    def status_client(self, p) -> str:
        m = re.search(r"(?m)^  client:   installed at (.+?);", p.stdout)
        self.assertIsNotNone(m, "--status names the client:\n" + self.out(p))
        return m.group(1)

    def test_i1328_status_names_the_client_the_doctor_checks(self) -> None:
        # two installs: --status and --doctor pick their client with the same helper (stage_pick_client), so they name the same one
        _old, new = self.two_installs()
        self.write_receipt(self.stage_bin)
        doctor = self.doctor()
        self.assertEqual(self.checked(doctor), f"{new} (ham v{NEW})")
        status = self.status()
        self.assertEqual(self.status_client(status), str(new), self.out(status))

    def assert_warned(self, words: str, *, path_first: Path | None = None) -> None:
        """--doctor prints `WARN client <words>` and --status `  warning:  <words>`; neither exit code changes (both 0 on this stage)."""
        doctor = self.doctor(path_first=path_first)
        self.assertEqual(doctor.returncode, 0, self.out(doctor))
        self.assertIn(f"WARN client {words}\n", doctor.stdout, self.out(doctor))
        status = self.status(path_first=path_first)
        self.assertEqual(status.returncode, 0, self.out(status))
        self.assertIn(f"  warning:  {words}\n", status.stdout, self.out(status))

    def test_i1328_a_receipt_folder_without_this_systems_client_is_warned_about(self) -> None:
        _old, new = self.two_installs()
        gone = self.tmp / "removed" / "bin"
        self.write_receipt(gone)
        self.assert_warned(f"the receipt of this stage names {gone} as the folder of the client, and it holds no ham of this system: "
                           f"the client checked is {new}", path_first=self.stage_bin)

    def test_i1328_another_client_first_on_the_path_is_warned_about(self) -> None:
        old, new = self.two_installs()
        self.write_receipt(self.stage_bin)
        self.assert_warned(f"another ham, {old}, starts first on your PATH, and the client checked is {new}. "
                           f"Run {new}, or put {new.parent} before {old.parent} on your PATH.", path_first=old.parent)

    def test_i1328_one_client_found_by_its_receipt_and_the_path_gets_no_client_warning(self) -> None:
        _old, new = self.two_installs()
        self.write_receipt(self.stage_bin)
        for p in (self.doctor(path_first=self.stage_bin), self.status(path_first=self.stage_bin)):
            self.assertEqual(p.returncode, 0, self.out(p))
            self.assertNotIn("WARN client ", p.stdout, self.out(p))
            self.assertNotIn("  warning:  ", p.stdout, self.out(p))


if __name__ == "__main__":
    unittest.main()
