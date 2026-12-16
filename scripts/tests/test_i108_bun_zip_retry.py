"""Issue 108: the Bun zip of `scripts/build-cline-fork.sh` is downloaded again after a failed transfer or a SHA-256 mismatch, with a pause.

The fork build fetched the pinned Bun zip with curl (which retries a failed transfer itself) and checked its SHA-256 once: one bad transfer
ended the build with `SHA-256 mismatch for <zip>: ...` and exit 8. The rule is now the one of `images/tools/fetch.sh`: HAMH_RETRY_ATTEMPTS
attempts in all (default 4) with the HAMH_RETRY_PAUSES pauses (default "5 15 45"), each failed attempt's file removed and one retry line for
each retry. After the last attempt the build fails in today's words with exit 8, and no zip stays in the work folder. A zip that is already in
the work folder and does not match is removed and fetched afresh within the same attempts.

The whole script clones the upstream tag first, so these cases run the lines of its toolchain step (from `TOOLS_DIR=` to the `ok bun` line)
as they stand, with a stand-in `curl` that answers the n-th request with `<plan>/<n>` (the last one given repeats; `<plan>/<n>.fail` makes it
exit 56), a stand-in `sleep` that records its pause, and the real `unzip`. Neither stand-in starts uv or python.
"""

from __future__ import annotations

import hashlib
import io
import os
import shutil
import stat
import subprocess  # nosec B404: tests start bash on the script's own lines with argument lists, never a shell string from outside
import tempfile
import unittest
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "scripts" / "build-cline-fork.sh"
ZIP = "bun-linux-x64.zip"
URL_TAIL = f"/bun-v1.3.13/{ZIP}"

PLANNED_CURL = r"""#!/usr/bin/env bash
out="" url=""
while [ $# -gt 0 ]; do
  case "$1" in -o | -w | --retry | --connect-timeout | --speed-limit | --speed-time) [ "$1" = -o ] && out=$2; shift 2 ;; -*) shift ;; *) url=$1; shift ;; esac
done
echo "$url" >> "$FAKE_PLAN/requests"
n=$(wc -l < "$FAKE_PLAN/requests")
while [ ! -e "$FAKE_PLAN/$n" ] && [ "$n" -gt 1 ]; do n=$((n - 1)); done
[ -e "$FAKE_PLAN/$n.fail" ] && { echo "curl: (56) Failure when receiving data from the peer" >&2; exit 56; }
cp "$FAKE_PLAN/$n" "$out"
"""
RECORDING_SLEEP = '#!/bin/sh\necho "$*" >> "$FAKE_PLAN/sleeps"\n'


def bun_zip(text: str) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        info = zipfile.ZipInfo("bun-linux-x64/bun")
        info.external_attr = 0o755 << 16
        zf.writestr(info, f"#!/bin/sh\necho {text}\n")
    return buf.getvalue()


GOOD = bun_zip("1.3.13")
OTHER = bun_zip("tampered")


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def toolchain_block() -> str:
    lines = SCRIPT.read_text().splitlines()
    start = next(i for i, ln in enumerate(lines) if ln.startswith('TOOLS_DIR="$WORK_DIR/tools/bun-v'))
    end = next(i for i in range(start, len(lines)) if lines[i].startswith('say "ok bun '))
    return "\n".join(lines[start:end + 1])


def retry_block() -> str:
    """The script's reading of the retry settings: from its `# ---- download retries` heading to the line that checks them for a build.
    The block is empty in a script without one, which then downloads as it did before issue 108."""
    lines = SCRIPT.read_text().splitlines()
    start = next((i for i, ln in enumerate(lines) if ln.startswith("# ---- download retries")), None)
    if start is None:
        return ""
    end = next(i for i in range(start, len(lines)) if lines[i].endswith("|| retry_settings"))
    return "\n".join(lines[start:end + 1])


class I108BunZipRetry(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="i108-bun-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.plan, self.bin, self.work = self.tmp / "plan", self.tmp / "bin", self.tmp / "work"
        for d in (self.plan, self.bin, self.work / "run" / "home"):
            d.mkdir(parents=True)
        for name, text in (("curl", PLANNED_CURL), ("sleep", RECORDING_SLEEP)):
            (self.bin / name).write_text(text)
            (self.bin / name).chmod(0o755)
        self.zip = self.work / "tools" / "bun-v1.3.13" / ZIP

    def answers(self, *bodies: "bytes | None") -> None:
        """The n-th request gets bodies[n-1] (the last one repeats); None is a failed transfer."""
        for n, body in enumerate(bodies, 1):
            (self.plan / str(n)).write_bytes(OTHER if body is None else body)
            if body is None:
                (self.plan / f"{n}.fail").write_text("")

    def run_block(self, **settings: str) -> subprocess.CompletedProcess:
        prelude = ("set -euo pipefail\nPROG=build-cline-fork\nMODE=build\n"
                   "die() { local code=$1; shift; printf '%s: FAIL: %s\\n' \"$PROG\" \"$*\" >&2; exit \"$code\"; }\n"
                   "say() { printf '%s\\n' \"$*\"; }\nsha256_of() { sha256sum \"$1\" | cut -d' ' -f1; }\n"
                   f"WORK_DIR={self.work} RUN_DIR={self.work}/run BUN_ZIP={ZIP} BUN_SHA={sha256(GOOD)} L_toolchain_bun_version=1.3.13\n")
        script = prelude + retry_block() + "\n" + toolchain_block() + '\necho "BUN_DIR=$BUN_DIR"\n'
        env = {k: v for k, v in os.environ.items() if not k.startswith("HAMH_RETRY_")}
        env.update({"PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE_PLAN": str(self.plan), **settings})
        return subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=env, timeout=120, cwd=self.tmp)  # nosec B603: argument list, the script's own lines; B607: bash is looked up on PATH as the script is  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string

    def requests(self) -> "list[str]":
        p = self.plan / "requests"
        return p.read_text().splitlines() if p.exists() else []

    def sleeps(self) -> "list[str]":
        p = self.plan / "sleeps"
        return p.read_text().splitlines() if p.exists() else []

    def test_i108_wrong_bytes_once_then_the_pinned_zip_is_used_after_two_requests(self) -> None:
        self.answers(OTHER, GOOD)
        proc = self.run_block(HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 2, proc.stderr)
        self.assertTrue(self.requests()[0].endswith(URL_TAIL), self.requests())
        self.assertEqual(self.zip.read_bytes(), GOOD)
        self.assertIn(f"ok bun 1.3.13 {ZIP} sha256 {sha256(GOOD)}", proc.stdout.splitlines())
        self.assertIn(f"build-cline-fork: retry: {ZIP} attempt 1 of 4: SHA-256 lock {sha256(GOOD)}, file {sha256(OTHER)}; fetching again in 0s",
                      proc.stderr.splitlines())
        self.assertEqual(self.sleeps(), ["0"])
        self.assertEqual(sorted(p.name for p in self.zip.parent.iterdir()), [ZIP], "no staging file is left")

    def test_i108_a_failed_transfer_then_the_pinned_zip_is_used(self) -> None:
        self.answers(None, GOOD)
        proc = self.run_block(HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 2)
        self.assertIn(f"build-cline-fork: retry: {ZIP} attempt 1 of 4: download failed (curl exit status 56); fetching again in 0s", proc.stderr.splitlines())
        self.assertEqual(self.zip.read_bytes(), GOOD)

    def test_i108_wrong_bytes_every_time_fail_with_exit_8_in_todays_words_after_the_set_attempts(self) -> None:
        self.answers(OTHER)
        proc = self.run_block(HAMH_RETRY_ATTEMPTS="3", HAMH_RETRY_PAUSES="0.02 0.01")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 3, f"exactly the set attempts: {proc.stderr}")
        self.assertEqual(len([ln for ln in proc.stderr.splitlines() if ": retry: " in ln]), 2, proc.stderr)
        self.assertEqual(proc.stderr.splitlines()[-1],
                         f"build-cline-fork: FAIL: SHA-256 mismatch for {ZIP}: lock {sha256(GOOD)}, file {sha256(OTHER)} (file removed)")
        self.assertEqual(self.sleeps(), ["0.02", "0.01"], "the pause before attempt n+1 is the n-th value of HAMH_RETRY_PAUSES")
        self.assertEqual(list(self.zip.parent.iterdir()), [], "a zip that never matched is never put in place")

    def test_i108_the_default_is_four_attempts_with_pauses_of_5_15_and_45_seconds(self) -> None:
        self.answers(OTHER)
        proc = self.run_block()
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 4)
        self.assertEqual(self.sleeps(), ["5", "15", "45"])

    def test_i108_a_transfer_that_never_works_fails_with_exit_8_in_todays_words(self) -> None:
        self.answers(None)
        proc = self.run_block(HAMH_RETRY_ATTEMPTS="2", HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 2)
        self.assertRegex(proc.stderr.splitlines()[-1], r"^build-cline-fork: FAIL: download failed: https://\S+/bun-v1\.3\.13/bun-linux-x64\.zip$")
        self.assertFalse(self.zip.exists())

    def test_i108_a_zip_in_the_work_folder_that_does_not_match_is_removed_and_fetched_afresh(self) -> None:
        self.zip.parent.mkdir(parents=True)
        self.zip.write_bytes(OTHER)
        self.answers(GOOD)
        proc = self.run_block(HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(len(self.requests()), 1)
        self.assertEqual(self.zip.read_bytes(), GOOD)

    def test_i108_a_zip_in_the_work_folder_that_matches_is_not_fetched(self) -> None:
        self.zip.parent.mkdir(parents=True)
        self.zip.write_bytes(GOOD)
        proc = self.run_block()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.requests(), [])

    def test_i108_a_malformed_setting_stops_a_build_with_exit_2_before_anything_else(self) -> None:
        """The settings are read right after the arguments of a build, before the lock and the clone; a verify-only run downloads nothing and does not
        read them. The lock named here does not exist, so a script that went on would stop with exit 3 at the lock."""
        work = self.tmp / "fork-work"
        home = self.tmp / "home"
        home.mkdir()
        missing = self.tmp / "no-such-lock.toml"
        for key, value in (("HAMH_RETRY_ATTEMPTS", "0"), ("HAMH_RETRY_ATTEMPTS", "two"), ("HAMH_RETRY_PAUSES", "5,15"), ("HAMH_RETRY_PAUSES", "")):
            with self.subTest(key=key, value=value):
                env = {"PATH": os.environ["PATH"], "HOME": str(home), "CLINE_FORK_WORK_DIR": str(work), key: value}
                build = subprocess.run(["bash", str(SCRIPT), "--no-gate", "--lock", str(missing)], capture_output=True, text=True, env=env, timeout=120, cwd=self.tmp)  # nosec B603: argument list, no shell, the script under test; B607: bash is looked up on PATH
                self.assertEqual(build.returncode, 2, build.stdout + build.stderr)
                self.assertIn(f"build-cline-fork: FAIL: {key} must be", build.stderr)
                verify = subprocess.run(["bash", str(SCRIPT), "--verify-only", "--lock", str(missing)], capture_output=True, text=True, env=env, timeout=120, cwd=self.tmp)  # nosec B603: argument list, no shell, the script under test; B607: bash is looked up on PATH
                self.assertEqual(verify.returncode, 3, verify.stdout + verify.stderr)
                self.assertNotIn(key, verify.stderr, "a verify-only run does not read the settings")
        self.assertEqual(sorted(os.listdir(home)), [], "the script wrote nothing into HOME")

if __name__ == "__main__":
    unittest.main()
