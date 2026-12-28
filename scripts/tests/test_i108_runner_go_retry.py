"""Issue 108: the Go archive of `scripts/setup/runner-toolchain.sh` is downloaded again after a failed transfer or a SHA-256 mismatch, with a pause.

The setup runner fetched the Go row of images/tools/lang/lang.lock with curl (which retries a failed transfer itself) and checked its SHA-256
once: one bad transfer ended the toolchain step with `TOOLCHAIN FAIL go sha256 ...`. The rule is now the one of `images/tools/fetch.sh`:
HAMH_RETRY_ATTEMPTS attempts in all (default 4) with the HAMH_RETRY_PAUSES pauses (default "5 15 45"), the file of a failed attempt removed and
one `retry:` line of its `retry_run` for each retry (issue 1525: the script calls that file and holds no copy of the loop). After the last attempt the
step fails in today's words, nothing is unpacked and no archive stays.

The made-up tree of test_setup_runner_toolchain.py (`Rig`: the stand-in tools_lock.py, rustup, docker and dockerd) runs the script; a `curl` on
PATH answers the n-th request with `<plan>/<n>` (the last one given repeats; `<plan>/<n>.fail` makes it exit 56) and a `sleep` on PATH records
each pause and waits none. The Docker daemon of the rig is up from the start, so the script's Docker step calls no sleep. Neither stand-in starts
uv or python.
"""

from __future__ import annotations

import hashlib
import subprocess  # nosec B404: starts the script under test with an argument list, never a shell
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import test_setup_runner_toolchain as rt  # noqa: E402 (the made-up tree; a module attribute, so its cases are not collected here)

PLANNED_CURL = r"""#!/usr/bin/env bash
out="" url=""
while [ $# -gt 0 ]; do
  case "$1" in -o | -w | --retry | --connect-timeout) [ "$1" = -o ] && out=$2; shift 2 ;; -*) shift ;; *) url=$1; shift ;; esac
done
echo "$url" >> "$FAKE_PLAN/requests"
n=$(wc -l < "$FAKE_PLAN/requests")
while [ ! -e "$FAKE_PLAN/$n" ] && [ "$n" -gt 1 ]; do n=$((n - 1)); done
[ -e "$FAKE_PLAN/$n.fail" ] && { echo "curl: (56) Failure when receiving data from the peer" >&2; exit 56; }
cp "$FAKE_PLAN/$n" "$out"
"""
RECORDING_SLEEP = '#!/bin/sh\necho "$*" >> "$FAKE_PLAN/sleeps"\n'
PAGE = b"<html>502 Bad Gateway from a proxy in the middle</html>\n"
NAME = f"go{rt.GO}.linux-amd64.tar.gz"
ARCHIVE = "the archive of the rig"


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class I108GoArchiveRetry(rt.Base):
    def rig(self, *bodies: "bytes | str | None", sha_ok: bool = True) -> rt.Rig:
        """A Rig whose curl gives the n-th request bodies[n-1] (the last one repeats): bytes, ARCHIVE for the rig's own archive, None for a failed
        transfer. No bodies: the archive for every request."""
        rig = rt.Rig(self, sha_ok=sha_ok)
        self.plan = rig.tmp / "plan"
        self.plan.mkdir()
        for n, body in enumerate(bodies or (ARCHIVE,), 1):
            (self.plan / str(n)).write_bytes(rig.archive if body == ARCHIVE else PAGE if body is None else body)
            if body is None:
                (self.plan / f"{n}.fail").write_text("")
        for name, text in (("curl", PLANNED_CURL), ("sleep", RECORDING_SLEEP)):
            (rig.bin / name).write_text(text)
            (rig.bin / name).chmod(0o755)
        rig.docker_up.write_text("")
        return rig

    def start(self, rig: rt.Rig, **settings: "str | None") -> subprocess.CompletedProcess:
        """The script in the rig with the retry settings given (None: the variable is not set, whatever the rig sets)."""
        env = rig.env(FAKE_PLAN=str(self.plan))
        for key, value in settings.items():
            env.pop(key, None)
            if value is not None:
                env[key] = value
        return subprocess.run(["bash", str(rig.tree / "scripts/setup/runner-toolchain.sh"), str(rig.tools)], cwd=rig.tree, env=env,  # nosec B603: argument list, no shell, the script under test in its made-up tree; B607: bash from PATH as the script is
                              capture_output=True, text=True, timeout=rt.limit(120))

    def requests(self) -> "list[str]":
        p = self.plan / "requests"
        return p.read_text().splitlines() if p.exists() else []

    def pauses(self) -> "list[str]":
        p = self.plan / "sleeps"
        return p.read_text().splitlines() if p.exists() else []

    @staticmethod
    def retries(proc: subprocess.CompletedProcess) -> "list[str]":
        return [ln for ln in proc.stderr.splitlines() if ln.startswith("retry: ") and "retrying in" in ln]

    def test_i108_wrong_bytes_once_then_the_pinned_archive_installs_after_two_requests(self) -> None:
        rig = self.rig(PAGE, ARCHIVE)
        proc = self.start(rig, HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 2, proc.stdout)
        self.assertTrue(self.requests()[0].endswith("/" + NAME), self.requests())
        self.assertEqual(self.retries(proc), [f"retry: download of {NAME} attempt 1 of 4 failed (exit status 65); retrying in 0s"])
        self.assertRegex(proc.stderr, f"SHA-256 of .*{NAME} is {sha256(PAGE)}, wanted {sha256(rig.archive)}")
        self.assertTrue((rig.tools / "go" / "bin" / "go").exists())
        self.assertTrue(rt.last_line(proc).startswith("TOOLCHAIN PASS "), proc.stdout)
        self.assertEqual(self.pauses(), ["0"])
        self.assertEqual(sorted(p.name for p in (rig.tools / "dl").iterdir()), [NAME], "no staging file is left")

    def test_i108_a_failed_transfer_then_the_pinned_archive_installs(self) -> None:
        rig = self.rig(None, ARCHIVE)
        proc = self.start(rig, HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 2)
        self.assertEqual(self.retries(proc), [f"retry: download of {NAME} attempt 1 of 4 failed (exit status 56); retrying in 0s"])
        self.assertTrue((rig.tools / "go" / "bin" / "go").exists())

    def test_i108_wrong_bytes_every_time_fail_in_todays_words_after_the_set_attempts(self) -> None:
        rig = self.rig(sha_ok=False)
        proc = self.start(rig, HAMH_RETRY_ATTEMPTS="3", HAMH_RETRY_PAUSES="0.02 0.01")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 3, f"exactly the set attempts: {proc.stdout}")
        self.assertEqual(len(self.retries(proc)), 2, proc.stdout)
        self.assertEqual(rt.last_line(proc), f"TOOLCHAIN FAIL go sha256 of {NAME} is not the {'0' * 64} that images/tools/lang/lang.lock pins")
        self.assertEqual(self.pauses(), ["0.02", "0.01"], "the pause before attempt n+1 is the n-th value of HAMH_RETRY_PAUSES")
        self.assertFalse((rig.tools / "go" / "bin" / "go").exists(), "an archive that never matched is not unpacked")
        self.assertEqual(list((rig.tools / "dl").iterdir()), [], "an archive that never matched is not kept")

    def test_i108_the_default_is_four_attempts_with_pauses_of_5_15_and_45_seconds(self) -> None:
        rig = self.rig(sha_ok=False)
        proc = self.start(rig, HAMH_RETRY_ATTEMPTS=None, HAMH_RETRY_PAUSES=None)
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 4)
        self.assertEqual(self.pauses(), ["5", "15", "45"])

    def test_i108_a_transfer_that_never_works_fails_in_todays_words(self) -> None:
        rig = self.rig(None)
        proc = self.start(rig, HAMH_RETRY_ATTEMPTS="2", HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 2)
        self.assertRegex(rt.last_line(proc), rf"^TOOLCHAIN FAIL go download of file://\S+/{NAME} failed$")
        self.assertFalse((rig.tools / "go" / "bin" / "go").exists())

    def test_i108_a_malformed_setting_is_a_usage_error_before_anything_is_installed(self) -> None:
        for key, value in (("HAMH_RETRY_ATTEMPTS", "0"), ("HAMH_RETRY_ATTEMPTS", "two"), ("HAMH_RETRY_PAUSES", "5,15"), ("HAMH_RETRY_PAUSES", "")):
            with self.subTest(key=key, value=value):
                rig = self.rig()
                proc = self.start(rig, **{key: value})
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                self.assertIn(f"retry: {key} must be", proc.stderr)
                self.assertEqual(rig.lock_calls(), [], "nothing is installed before the usage error")
                self.assertEqual(self.requests(), [])


if __name__ == "__main__":
    unittest.main()
