"""Issue 1486: the fork build pulls its pinned build image from a mirror of Docker Official Images, checks the digest and retries a throttled pull.

`scripts/build-cline-fork.sh` pulled the lock's `toolchain.build_image` (`node:22-bookworm@sha256:...`) from Docker Hub with one plain `docker pull`.
CodeBuild builds share outbound addresses, so other builds can use up Docker Hub's anonymous allowance, and a setup update then failed with
`SETUP-EXIT 5` at `fork-binary`. The pull section now reads `CLINE_FORK_IMAGE_MIRROR` (unset: `public.ecr.aws/docker/library`; empty: the pin from
Docker Hub), pulls `<mirror>/<name>@sha256:<digest>`, retries a failed pull with `HAMH_RETRY_ATTEMPTS` and `HAMH_RETRY_PAUSES` (an answer that the
image does not exist fails at once), checks the RepoDigests of what it pulled and names the rate limit, the registry and the variable when it fails.

The whole script clones the upstream tag first, so these cases run the lines of its pull section (from `IMAGE=$L_toolchain_build_image` to the
`say "ok image ` line) as they stand, as test_i108_bun_zip_retry.py runs the toolchain lines, with a stand-in `docker` that records every argument
list and answers from a plan, and a stand-in `sleep` that records its pauses. No container starts, no registry is reached.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess  # nosec B404: tests start bash on the script's own lines with argument lists, never a shell string from outside
import tempfile
import tomllib
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "scripts" / "build-cline-fork.sh"
NODE_SH = REPO / "scripts" / "node.sh"
PIN = tomllib.loads((REPO / "engine" / "cline" / "lock.toml").read_text())["toolchain"]["build_image"]
DIGEST = PIN.split("@sha256:", 1)[1]
OTHER_DIGEST = "0" * 64
MIRROR = f"public.ecr.aws/docker/library/node@sha256:{DIGEST}"
THROTTLE = "toomanyrequests: You have reached your unauthenticated pull rate limit"

# The stand-in docker. Every call appends its arguments (tab-separated) to $FAKE/calls.
#   image inspect --format '{{json .RepoDigests}}' <ref>: prints $FAKE/repodigests (exit 1 when $FAKE/inspect-fails exists)
#   image inspect <ref>: exit 0 when <ref> is a line of $FAKE/held, else exit 1
#   pull -q <ref>: appends <ref> to $FAKE/pulls; the n-th pull answers from $FAKE/answer.<n> (the highest given n repeats): its text on stderr and
#                  exit 1, or exit 0 with the reference when $FAKE/answer.<n>.ok exists; no answer file at all is a success
FAKE_DOCKER = r'''#!/usr/bin/env bash
printf '%s\t' "$@" >>"$FAKE/calls"; printf '\n' >>"$FAKE/calls"
if [ "$1" = image ] && [ "$2" = inspect ]; then
  if [ "$3" = --format ]; then
    [ ! -e "$FAKE/inspect-fails" ] || { echo "Error: No such image: $5" >&2; exit 1; }
    cat "$FAKE/repodigests"; exit 0
  fi
  [ -f "$FAKE/held" ] && grep -Fxq -- "$3" "$FAKE/held" && exit 0
  echo "Error: No such image: $3" >&2; exit 1
fi
if [ "$1" = pull ] && [ "$2" = -q ]; then
  echo "$3" >>"$FAKE/pulls"
  n=$(wc -l <"$FAKE/pulls")
  while [ ! -e "$FAKE/answer.$n" ] && [ "$n" -gt 1 ]; do n=$((n - 1)); done
  [ -e "$FAKE/answer.$n" ] || { echo "$3"; exit 0; }
  [ ! -e "$FAKE/answer.$n.ok" ] || { echo "$3"; exit 0; }
  cat "$FAKE/answer.$n" >&2; exit 1
fi
echo "fake docker: $*" >&2; exit 9
'''
RECORDING_SLEEP = '#!/bin/sh\necho "$*" >> "$FAKE/sleeps"\n'


def lines_of(path: Path) -> "list[str]":
    return path.read_text().splitlines()


def pull_section() -> str:
    """The script's pull section: from `IMAGE=$L_toolchain_build_image` to the first line after it that begins `say "ok image `."""
    lines = lines_of(SCRIPT)
    start = next(i for i, ln in enumerate(lines) if ln == "IMAGE=$L_toolchain_build_image")
    end = next(i for i in range(start, len(lines)) if lines[i].startswith('say "ok image '))
    return "\n".join(lines[start:end + 1])


def retry_block() -> str:
    """The script's reading of the retry settings, as test_i108_bun_zip_retry.py cuts it."""
    lines = lines_of(SCRIPT)
    start = next(i for i, ln in enumerate(lines) if ln.startswith("# ---- download retries"))
    end = next(i for i in range(start, len(lines)) if lines[i].endswith("|| retry_settings"))
    return "\n".join(lines[start:end + 1])


def function_of(path: Path, name: str) -> "str | None":
    """The lines of `<name>() {` up to the first line that is `}`, or None when the file defines no such function."""
    lines = lines_of(path)
    start = next((i for i, ln in enumerate(lines) if ln.startswith(f"{name}() {{")), None)
    if start is None:
        return None
    end = next(i for i in range(start, len(lines)) if lines[i] == "}")
    return "\n".join(lines[start:end + 1])


def bash(script: str, env: dict, cwd: Path) -> subprocess.CompletedProcess:
    return subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=env, timeout=120, cwd=cwd)  # nosec B603: argument list, the script's own lines; B607: bash is looked up on PATH as the script is  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string


class PullSection(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="i1486-pull-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.fake, self.bin, self.run_dir = self.tmp / "fake", self.tmp / "bin", self.tmp / "run"
        for d in (self.fake, self.bin, self.run_dir / "home"):
            d.mkdir(parents=True)
        for name, text in (("docker", FAKE_DOCKER), ("sleep", RECORDING_SLEEP)):
            (self.bin / name).write_text(text)
            (self.bin / name).chmod(0o755)
        self.digests(f'["{MIRROR}"]')

    # ---- the plan ----
    def held(self, *refs: str) -> None:
        (self.fake / "held").write_text("".join(f"{r}\n" for r in refs))

    def answers(self, *texts: "str | None") -> None:
        """The n-th pull gets texts[n-1] (the last one repeats): a text is a failure with that output, None a success."""
        for n, text in enumerate(texts, 1):
            (self.fake / f"answer.{n}").write_text(text or "")
            if text is None:
                (self.fake / f"answer.{n}.ok").write_text("")

    def digests(self, text: str) -> None:
        (self.fake / "repodigests").write_text(text + "\n")

    # ---- the run ----
    def run_section(self, pin: str = PIN, **settings: str) -> subprocess.CompletedProcess:
        prelude = ("set -euo pipefail\nPROG=build-cline-fork\nMODE=build\n"
                   "die() { local code=$1; shift; printf '%s: FAIL: %s\\n' \"$PROG\" \"$*\" >&2; exit \"$code\"; }\n"
                   "say() { printf '%s\\n' \"$*\"; }\n"
                   f"RUN_DIR={self.run_dir}\nL_toolchain_build_image='{pin}'\n")
        script = prelude + retry_block() + "\n" + pull_section() + '\necho "RUN_IMAGE=${RUN_IMAGE-<unset>}"\n'
        env = {k: v for k, v in os.environ.items() if not k.startswith("HAMH_RETRY_") and k != "CLINE_FORK_IMAGE_MIRROR"}
        env.update({"PATH": f"{self.bin}:{os.environ['PATH']}", "FAKE": str(self.fake), **settings})
        return bash(script, env, self.tmp)

    def calls(self) -> "list[list[str]]":
        p = self.fake / "calls"
        return [ln.rstrip("\t").split("\t") for ln in p.read_text().splitlines()] if p.exists() else []

    def pulls(self) -> "list[str]":
        p = self.fake / "pulls"
        return p.read_text().splitlines() if p.exists() else []

    def sleeps(self) -> "list[str]":
        p = self.fake / "sleeps"
        return p.read_text().splitlines() if p.exists() else []

    def retry_lines(self, proc: subprocess.CompletedProcess) -> "list[str]":
        return [ln for ln in proc.stderr.splitlines() if ln.startswith("build-cline-fork: retry: ")]

    def fail_line(self, proc: subprocess.CompletedProcess) -> str:
        lines = [ln for ln in proc.stderr.splitlines() if ln.startswith("build-cline-fork: FAIL: ")]
        self.assertEqual(len(lines), 1, proc.stderr)
        return lines[0]

    def run_image(self, proc: subprocess.CompletedProcess) -> str:
        return next(ln for ln in proc.stdout.splitlines() if ln.startswith("RUN_IMAGE=")).split("=", 1)[1]

    def ok_line(self, proc: subprocess.CompletedProcess) -> str:
        return [ln for ln in proc.stdout.splitlines() if not ln.startswith("RUN_IMAGE=")][-1]

    # ---- the image name ----
    def test_i1486_unset_pulls_only_the_ecr_public_mirror_by_the_pinned_digest(self) -> None:
        proc = self.run_section()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.pulls(), [MIRROR], "the one pull is the mirror reference, without the tag")
        self.assertNotIn(":22-bookworm", self.pulls()[0])
        self.assertEqual(self.run_image(proc), MIRROR)
        self.assertEqual(self.ok_line(proc), f"ok image {PIN} as {MIRROR}")
        self.assertEqual(self.sleeps(), [])

    def test_i1486_empty_pulls_the_pin_from_docker_hub(self) -> None:
        self.digests(f'["node@sha256:{DIGEST}"]')
        proc = self.run_section(CLINE_FORK_IMAGE_MIRROR="")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.pulls(), [PIN])
        self.assertEqual(self.run_image(proc), PIN)
        self.assertEqual(self.ok_line(proc), f"ok image {PIN} as {PIN}")

    def test_i1486_a_custom_mirror_with_a_port_and_a_trailing_slash_gives_one_slash(self) -> None:
        ref = f"registry.example:5000/mirror/node@sha256:{DIGEST}"
        self.digests(f'["{ref}"]')
        proc = self.run_section(CLINE_FORK_IMAGE_MIRROR="registry.example:5000/mirror/")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.pulls(), [ref])
        self.assertEqual(self.run_image(proc), ref)

    def test_i1486_localhost_without_a_port_is_a_registry_host(self) -> None:
        ref = f"localhost/library/node@sha256:{DIGEST}"
        self.digests(f'["{ref}"]')
        proc = self.run_section(CLINE_FORK_IMAGE_MIRROR="localhost/library")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.pulls(), [ref])

    def test_i1486_a_localhost_mirror_is_a_registry_host(self) -> None:
        ref = f"localhost:5000/node@sha256:{DIGEST}"
        self.digests(f'["{ref}"]')
        proc = self.run_section(CLINE_FORK_IMAGE_MIRROR="localhost:5000")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.pulls(), [ref])

    def test_i1486_an_invalid_mirror_exits_2_before_any_docker_call(self) -> None:
        for value in ("Public.ECR.aws", "https://x.example", "corp/cache", "cache"):
            with self.subTest(value=value):
                (self.fake / "calls").unlink(missing_ok=True)
                proc = self.run_section(CLINE_FORK_IMAGE_MIRROR=value)
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                line = self.fail_line(proc)
                self.assertIn("CLINE_FORK_IMAGE_MIRROR", line)
                self.assertIn(value, line)
                self.assertEqual(self.calls(), [], "no docker call before the variable is checked")

    def test_i1486_a_pin_with_a_namespace_or_a_registry_cannot_be_mirrored(self) -> None:
        for pin in (f"library/node:22-bookworm@sha256:{DIGEST}", f"ghcr.io/example/node@sha256:{DIGEST}"):
            with self.subTest(pin=pin):
                (self.fake / "calls").unlink(missing_ok=True)
                proc = self.run_section(pin=pin)
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                line = self.fail_line(proc)
                self.assertIn(pin, line)
                self.assertIn("CLINE_FORK_IMAGE_MIRROR", line)
                self.assertEqual(self.calls(), [])

    # ---- what the daemon already holds ----
    def test_i1486_a_held_pin_is_used_without_a_pull(self) -> None:
        self.held(PIN)
        proc = self.run_section()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual((self.pulls(), self.sleeps()), ([], []))
        self.assertEqual(self.run_image(proc), PIN)
        self.assertEqual(self.ok_line(proc), f"ok image {PIN} as {PIN}")

    def test_i1486_a_held_mirror_reference_is_used_without_a_pull(self) -> None:
        self.held(MIRROR)
        proc = self.run_section()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual((self.pulls(), self.sleeps()), ([], []))
        self.assertEqual(self.run_image(proc), MIRROR)
        self.assertEqual(self.ok_line(proc), f"ok image {PIN} as {MIRROR}")
        self.assertNotIn("--format", [a for c in self.calls() for a in c], "a held reference is not digest-checked")

    def test_i1486_when_both_are_held_the_pin_wins(self) -> None:
        self.held(MIRROR, PIN)
        proc = self.run_section()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual((self.pulls(), self.sleeps()), ([], []))
        self.assertEqual(self.run_image(proc), PIN)

    # ---- the retries ----
    def test_i1486_two_throttles_then_success_is_three_pulls_with_pauses_5_and_15(self) -> None:
        self.answers(THROTTLE, THROTTLE, None)
        proc = self.run_section()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(self.pulls(), [MIRROR] * 3)
        self.assertEqual(self.sleeps(), ["5", "15"])
        self.assertEqual(self.retry_lines(proc), [
            f"build-cline-fork: retry: docker pull {MIRROR} attempt 1 of 4: {THROTTLE}; pulling again in 5s",
            f"build-cline-fork: retry: docker pull {MIRROR} attempt 2 of 4: {THROTTLE}; pulling again in 15s",
        ])
        self.assertEqual(self.run_image(proc), MIRROR)

    def test_i1486_throttled_every_time_at_the_mirror_fails_naming_its_rate_limit_and_the_variable(self) -> None:
        self.answers(THROTTLE)
        proc = self.run_section()
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(self.pulls(), [MIRROR] * 4)
        self.assertEqual(self.sleeps(), ["5", "15", "45"])
        self.assertEqual(len(self.retry_lines(proc)), 3)
        self.assertEqual(self.fail_line(proc),
                         f"build-cline-fork: FAIL: docker pull {MIRROR} was refused by the pull rate limit of public.ecr.aws after 4 attempts ({THROTTLE}); "
                         "run the build again later, or set CLINE_FORK_IMAGE_MIRROR to another mirror of Docker Official Images (now public.ecr.aws/docker/library)")

    def test_i1486_throttled_every_time_at_docker_hub_names_docker_hubs_limit_and_the_mirror_variable(self) -> None:
        self.answers(THROTTLE)
        proc = self.run_section(CLINE_FORK_IMAGE_MIRROR="")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(self.pulls(), [PIN] * 4)
        self.assertEqual(self.sleeps(), ["5", "15", "45"])
        self.assertEqual(self.fail_line(proc),
                         f"build-cline-fork: FAIL: docker pull {PIN} was refused by Docker Hub's pull rate limit after 4 attempts ({THROTTLE}); "
                         "Docker Hub limits anonymous pulls and CodeBuild builds share outbound addresses: set CLINE_FORK_IMAGE_MIRROR to a mirror of "
                         "Docker Official Images (default public.ecr.aws/docker/library) in the environment of the build")

    def test_i1486_a_429_on_an_earlier_line_of_a_long_answer_is_a_rate_limit(self) -> None:
        self.answers("Error response from daemon: unexpected status\n429 Too Many Requests\nerror pulling image configuration: download failed\n\n")
        proc = self.run_section(HAMH_RETRY_ATTEMPTS="2", HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(len(self.pulls()), 2)
        line = self.fail_line(proc)
        self.assertIn("was refused by the pull rate limit of public.ecr.aws after 2 attempts (error pulling image configuration: download failed)", line)
        self.assertEqual(self.retry_lines(proc),
                         [f"build-cline-fork: retry: docker pull {MIRROR} attempt 1 of 2: error pulling image configuration: download failed; pulling again in 0s"])

    def test_i1486_one_attempt_is_one_pull_and_no_pause(self) -> None:
        self.answers(THROTTLE)
        proc = self.run_section(HAMH_RETRY_ATTEMPTS="1")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual((len(self.pulls()), self.sleeps()), (1, []))
        self.assertIn("after 1 attempts", self.fail_line(proc))

    def test_i1486_the_last_pause_repeats(self) -> None:
        self.answers(THROTTLE)
        proc = self.run_section(HAMH_RETRY_PAUSES="0 2")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(len(self.pulls()), 4)
        self.assertEqual(self.sleeps(), ["0", "2", "2"])

    def test_i1486_a_bare_429_alone_is_a_rate_limit(self) -> None:
        self.answers("Error response from daemon: received unexpected HTTP status: 429")
        proc = self.run_section(HAMH_RETRY_ATTEMPTS="2", HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertIn("was refused by the pull rate limit of public.ecr.aws after 2 attempts", self.fail_line(proc))

    def test_i1486_too_many_requests_alone_is_a_rate_limit(self) -> None:
        self.answers("Error response from daemon: Too Many Requests, slow down")
        proc = self.run_section(HAMH_RETRY_ATTEMPTS="2", HAMH_RETRY_PAUSES="0", CLINE_FORK_IMAGE_MIRROR="")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertIn("was refused by Docker Hub's pull rate limit after 2 attempts", self.fail_line(proc))

    def test_i1486_429_inside_a_longer_number_is_no_rate_limit(self) -> None:
        self.answers("read tcp 10.0.0.4:14291: i/o timeout")
        proc = self.run_section(HAMH_RETRY_ATTEMPTS="2", HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(len(self.pulls()), 2, "a timeout is retried")
        line = self.fail_line(proc)
        self.assertIn("failed after 2 attempts: read tcp 10.0.0.4:14291: i/o timeout (CLINE_FORK_IMAGE_MIRROR=", line)
        self.assertNotIn("rate limit", line)

    def test_i1486_every_answer_that_the_image_does_not_exist_fails_at_once(self) -> None:
        for answer in ("Error response from daemon: name unknown: repository not known", "Error: image node not found",
                       "invalid reference format", "no matching manifest for linux/arm64/v8 in the manifest list entries"):
            with self.subTest(answer=answer):
                for name in ("pulls", "sleeps"):
                    (self.fake / name).unlink(missing_ok=True)
                self.answers(answer)
                proc = self.run_section()
                self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
                self.assertEqual((len(self.pulls()), self.sleeps()), (1, []))
                self.assertIn(f"failed and is not retried: {answer} (CLINE_FORK_IMAGE_MIRROR=", self.fail_line(proc))

    def test_i1486_a_last_line_of_only_spaces_is_skipped(self) -> None:
        self.answers("error pulling image: unexpected EOF\n   \n\t\n")
        proc = self.run_section(HAMH_RETRY_ATTEMPTS="1")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertIn("failed after 1 attempts: error pulling image: unexpected EOF (CLINE_FORK_IMAGE_MIRROR=", self.fail_line(proc))

    def test_i1486_a_missing_manifest_fails_at_once(self) -> None:
        self.answers("Error response from daemon: manifest unknown: manifest unknown")
        proc = self.run_section()
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual((len(self.pulls()), self.sleeps()), (1, []))
        self.assertEqual(self.fail_line(proc),
                         f"build-cline-fork: FAIL: docker pull {MIRROR} failed and is not retried: Error response from daemon: manifest unknown: manifest unknown "
                         "(CLINE_FORK_IMAGE_MIRROR=public.ecr.aws/docker/library)")

    def test_i1486_another_error_every_time_is_retried_and_named(self) -> None:
        self.answers("read tcp 10.0.0.1:443: connection reset by peer")
        proc = self.run_section(CLINE_FORK_IMAGE_MIRROR="")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(len(self.pulls()), 4)
        self.assertEqual(self.fail_line(proc),
                         f"build-cline-fork: FAIL: docker pull {PIN} failed after 4 attempts: read tcp 10.0.0.1:443: connection reset by peer "
                         "(CLINE_FORK_IMAGE_MIRROR=empty: Docker Hub)")

    def test_i1486_an_empty_failed_answer_shows_no_output(self) -> None:
        self.answers("")
        proc = self.run_section(HAMH_RETRY_ATTEMPTS="2", HAMH_RETRY_PAUSES="0")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertEqual(self.retry_lines(proc), [f"build-cline-fork: retry: docker pull {MIRROR} attempt 1 of 2: no output; pulling again in 0s"])
        self.assertIn("failed after 2 attempts: no output (CLINE_FORK_IMAGE_MIRROR=", self.fail_line(proc))

    def test_i1486_the_last_line_is_cut_to_200_characters(self) -> None:
        self.answers("x" * 300)
        proc = self.run_section(HAMH_RETRY_ATTEMPTS="1")
        self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
        self.assertIn(f"failed after 1 attempts: {'x' * 200} (CLINE_FORK_IMAGE_MIRROR=", self.fail_line(proc))

    # ---- the digest check ----
    def test_i1486_the_pinned_digest_in_a_later_repodigests_entry_passes(self) -> None:
        self.digests(f'["registry.example/node@sha256:{OTHER_DIGEST}","{MIRROR}"]')
        proc = self.run_section()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn(["image", "inspect", "--format", "{{json .RepoDigests}}", MIRROR], self.calls())

    def test_i1486_a_pulled_image_without_the_pinned_digest_fails_with_exit_8(self) -> None:
        for listed in (f'["public.ecr.aws/docker/library/node@sha256:{OTHER_DIGEST}"]', "[]", None):
            with self.subTest(listed=listed):
                (self.fake / "pulls").unlink(missing_ok=True)
                (self.fake / "inspect-fails").unlink(missing_ok=True)
                if listed is None:
                    (self.fake / "inspect-fails").write_text("")
                else:
                    self.digests(listed)
                proc = self.run_section()
                self.assertEqual(proc.returncode, 8, proc.stdout + proc.stderr)
                line = self.fail_line(proc)
                self.assertIn(MIRROR, line)
                self.assertIn(f"sha256:{DIGEST}", line.replace(MIRROR, ""), "the line names the pin's digest apart from the reference")
                if listed is not None and listed != "[]":
                    self.assertIn(OTHER_DIGEST, line)
                self.assertNotIn("ok image", proc.stdout)


class ScriptText(unittest.TestCase):
    def test_i1486_every_later_docker_run_uses_the_held_reference_and_never_pulls(self) -> None:
        lines = lines_of(SCRIPT)
        end = next(i for i, ln in enumerate(lines) if ln.startswith('say "ok image '))
        runs = []
        i = end + 1
        while i < len(lines):
            if re.search(r"\bdocker run\b", lines[i]) and not lines[i].lstrip().startswith("#"):
                block = [lines[i]]
                while block[-1].rstrip().endswith("\\"):
                    i += 1
                    block.append(lines[i])
                runs.append("\n".join(block))
            i += 1
        self.assertGreaterEqual(len(runs), 3, "the passwd read, in_image and the build step")
        for run in runs:
            with self.subTest(run=run.splitlines()[0]):
                self.assertIn("docker run --rm --pull=never ", run)
                self.assertIn('"$RUN_IMAGE"', run)
                self.assertNotIn('"$IMAGE"', run)

    def test_i1486_the_records_keep_the_lock_pin(self) -> None:
        text = SCRIPT.read_text()
        self.assertIn('\\"build_image\\": \\"$IMAGE\\"', text)
        self.assertIn('"buildImage": "$IMAGE"', text)
        self.assertIn('say "building $TARGET in $IMAGE: $BUILD_CMD"', text)
        self.assertIn("public.ecr.aws/docker/library", text)


class VerifyOnly(unittest.TestCase):
    def test_i1486_a_verify_only_run_does_not_read_the_mirror_variable(self) -> None:
        """The variable is read in the pull section, which a --verify-only run never reaches. The lock named here does not exist, so the run stops
        with exit 3 at the lock; a script that checked the variable first would stop with exit 2 and name it."""
        tmp = Path(tempfile.mkdtemp(prefix="i1486-verify-"))
        self.addCleanup(shutil.rmtree, tmp, True)
        home = tmp / "home"
        home.mkdir()
        env = {"PATH": os.environ["PATH"], "HOME": str(home), "CLINE_FORK_WORK_DIR": str(tmp / "fork-work"), "CLINE_FORK_IMAGE_MIRROR": "corp/cache"}
        proc = subprocess.run(["bash", str(SCRIPT), "--verify-only", "--lock", str(tmp / "no-such-lock.toml")], capture_output=True, text=True, env=env, timeout=120, cwd=tmp)  # nosec B603: argument list, no shell, the script under test; B607: bash is looked up on PATH
        self.assertEqual(proc.returncode, 3, proc.stdout + proc.stderr)
        self.assertNotIn("CLINE_FORK_IMAGE_MIRROR", proc.stderr)


class MirrorRefCopies(unittest.TestCase):
    """The fork script's `mirror_ref` is a copy of node.sh's: both, each cut from its script, give the same answer for the same pins and prefixes."""

    CASES = (
        (PIN, "public.ecr.aws/docker/library"),
        (f"node@sha256:{DIGEST}", "public.ecr.aws/docker/library"),
        (PIN, "registry.example:5000/mirror/"),
        (f"library/node:22-bookworm@sha256:{DIGEST}", "public.ecr.aws/docker/library"),
        (f"ghcr.io/example/node@sha256:{DIGEST}", "public.ecr.aws/docker/library"),
        ("node:22-bookworm", "public.ecr.aws/docker/library"),
    )

    def answer(self, function: str, pin: str, prefix: str) -> "tuple[int, str]":
        script = f"set -u\n{function}\nmirror_ref \"$1\" \"$2\"\n"
        proc = subprocess.run(["bash", "-c", script, "mirror", pin, prefix], capture_output=True, text=True, timeout=60)  # nosec B603: argument list, the scripts' own lines; B607: bash is looked up on PATH  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
        return proc.returncode, proc.stdout

    def test_i1486_the_fork_copy_of_mirror_ref_answers_as_node_sh_does(self) -> None:
        node = function_of(NODE_SH, "mirror_ref")
        fork = function_of(SCRIPT, "mirror_ref")
        self.assertIsNotNone(node, "scripts/node.sh defines mirror_ref")
        self.assertIsNotNone(fork, "scripts/build-cline-fork.sh defines its copy of mirror_ref")
        self.assertEqual(self.answer(fork, PIN, "public.ecr.aws/docker/library"), (0, MIRROR + "\n"))
        self.assertEqual(self.answer(fork, PIN, "registry.example:5000/mirror/"), (0, f"registry.example:5000/mirror/node@sha256:{DIGEST}\n"))
        for pin, prefix in self.CASES:
            with self.subTest(pin=pin, prefix=prefix):
                self.assertEqual(self.answer(fork, pin, prefix), self.answer(node, pin, prefix))
        for pin, prefix in self.CASES[3:]:
            with self.subTest(refused=pin):
                self.assertNotEqual(self.answer(fork, pin, prefix)[0], 0)


if __name__ == "__main__":
    unittest.main()

