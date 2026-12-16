"""A setup that is stopping keeps its word about the deploy lock when more signals come (ruling 178 (b) of the lead).

`setup.sh` holds the stage's deploy lock `/hamh/<stage>/deploy-lock` from the question to the end of its build, and the stage starts no new runs while a lock
without the line `deploys=no` is there. So every end of setup gives back a lock that records no build, or leaves it to the build it records. That word held
for one Ctrl-C. A second or a third one, sent while setup was already stopping, ended bash in the middle of the release: the lock stayed without a build,
nothing said so, and the stage started no runs for up to 30 minutes. These cases hold the repairs:

1. The stop takes no further signal. The four functions that end a run on a signal (`rn_lock_interrupted` and `rn_interrupted` of scripts/setup/runner.sh,
   `full_gate_interrupted` and `full_local_interrupted` of scripts/setup/full.sh) and the EXIT handler of the lock (`rn_lock_on_exit`) ignore INT, TERM and HUP
   from their first line. Each case holds setup in the pause where the first signal finds it, then holds the call of the stop itself (`held_call` of
   setup_full_support.py: the stand-in keeps the answer to signals it was started with, as the AWS CLI does), sends two more signals there, and lets the call go
   on. While no signal is taken, every call of the AWS CLI carries the CLI's own time limits (`SETUP_STOP_CONNECT_SECONDS` and `SETUP_STOP_READ_SECONDS` of
   scripts/setup/lib.sh), so each try of a call ends by itself when the account does not answer: `StopBoundCase`. Setup names no number of tries, so the
   CLI makes a throttled call of a stop again as it does in a run that goes on: `StopKeepsTheCliTriesCase`.
2. The lock's first moments. A signal that ends setup while the create of its lock is under way finds the EXIT handler in place and a mark that the lock may
   be held (`RN_LOCK_MAYBE`): the handler reads the lock and gives back only one that carries this run's token. `FirstMomentsCase` holds the create of both takes
   (`rn_lease_take`, and `rn_lease_take_soft` for the removal of a runner that an earlier setup left) after the account took the write.
3. The build that prints the CDK bootstrap template. A run that is stopped while it starts that build says that the build may be running in the account, and
   how to look: `TemplateBuildSaidCase`.
4. A hang-up and a closed terminal (rulings 196 (c) and 201). From before the create of its lock on, setup has a handler for a hang-up
   (`rn_lock_hangup` of scripts/setup/runner.sh, beside the EXIT handler): it takes no further signal, gives the lock back as the EXIT handler would,
   and ends setup by the hang-up. Without it, bash 5.2 from its patch 14 on ended at once at a second hang-up that came while it handled the
   first, before its EXIT handler had run, and the lock stayed with nothing said. A closed terminal sends two (the terminal's shell hangs up its
   jobs, and the kernel hangs up the foreground group when that shell ends), and the shell of a command substitution that waits for a program sends
   one hang-up on to setup's whole process group. `ClosedTerminalCase` closes a pseudo terminal with an interactive shell in front of setup;
   `OneHangupCase` sends one hang-up at seven places, and Ctrl-C with a hang-up in the same moment at one; `HangupIgnoredCase` holds what a setup
   does that was started with hang-ups ignored; `HangupTrapTextCase` holds the two lines of the trap's text, which bash 5.2 needs to run the
   handler while it scans a command substitution, and that the handler makes the release itself.
   `CallFunctionCase` holds what a caller of `awsx` and `aws_run` of scripts/setup/lib.sh gets.
5. A lock that is kept for a build whose start was under way. The EXIT handler keeps the lock of a run that ends while it starts the build
   of the stage, because that build may have started. It writes one line to the log of the run that says so and what to do next, and says the same
   on the screen unless the function that stops the run after Ctrl-C has said it: `LockKeptAtTheStartCase`. The line is for a lock this run holds:
   `NoLockAtTheStartCase` runs the handler in a small script for a run that holds no lock and for one under a lock of the earlier format.

Every signal is sent while setup is held at a known place (`held`, the helper of this file that waits for the pause's stand-in or for the stand-in of one
call); SignalHoldCase of test_setup_b804_lock_left.py holds the setup tests to that. The tests run `setup.sh` from a stand-in checkout against the stand-in AWS
CLI (setup_fake_aws.py). Nothing here calls AWS.
"""

from __future__ import annotations

import json
import os
import pty
import re
import resource
import select
import shlex
import signal
import subprocess  # nosec B404: the look at the wrapper is started with an argument list, never a shell
import sys
import tempfile
import threading
import unittest
from pathlib import Path

from setup_full_support import run_script_that_stops_itself, signals_while_stopped
from setup_waits import GroupProcess, limit, running, wait_for
from test_setup_b804_lock_left import HUP_DEFAULT, RELEASED, SETTLING, THROTTLED, TOOLKIT, LeftBase
from test_setup_b804_wait import LOCK, MACHINE, TWO_SENTENCES, lock_lines
from test_setup_script import BASH, REPO, STUB_CARGO
from test_setup_update_guard import RUNS

# what a program started through HUP_DEFAULT prints about its own answer to a hang-up
HUP_LOOK = "import signal; print('default' if signal.getsignal(signal.SIGHUP) == signal.SIG_DFL else 'not default')"

# what setup gives the AWS CLI for every call it makes while it takes no signal (scripts/setup/lib.sh)
STOP_LIMITS = ["--cli-connect-timeout", "5", "--cli-read-timeout", "15"]
RUNNER = "hamh-setup-runner"
# as HUP_DEFAULT, the other way round: a program started by nohup or as a detached job
HUP_IGNORED = "import os, signal, sys; signal.signal(signal.SIGHUP, signal.SIG_IGN); os.execv(sys.argv[1], sys.argv[1:])"
# The terminal of ClosedTerminalCase. TERMINAL_SHELL is what GroupProcess starts in a session of its own: it takes the slave side of a pseudo terminal as its
# controlling terminal, puts SIGHUP at its default (as HUP_DEFAULT does) and becomes an interactive bash, the shell of a terminal window.
TERMINAL_SHELL = ("import fcntl, os, signal, sys, termios\n"
                  "fd = os.open(sys.argv[1], os.O_RDWR)\n"
                  "fcntl.ioctl(fd, termios.TIOCSCTTY, 0)\n"
                  "for n in (0, 1, 2):\n"
                  "    os.dup2(fd, n)\n"
                  "if fd > 2:\n"
                  "    os.close(fd)\n"
                  "signal.signal(signal.SIGHUP, signal.SIG_DFL)\n"
                  "os.execv(sys.argv[2], sys.argv[2:])\n")
# STATUS_KEEPER stands between that shell and setup, in the process group of the shell's job, because a shell that a closed terminal ends tells nobody
# how its job ended. It handles SIGHUP itself (a handled signal is back at its default in a program it starts), starts setup, writes setup's process
# number to `<file>.pid`, waits for it and writes its wait status to `<file>`: the exit status, or minus the number of the signal that ended it.
STATUS_KEEPER = ("import os, signal, subprocess, sys\n"
                 "signal.signal(signal.SIGHUP, lambda *_: None)\n"
                 "setup = subprocess.Popen(sys.argv[2:])\n"
                 "for name, value in ((sys.argv[1] + '.pid', lambda: setup.pid), (sys.argv[1], setup.wait)):\n"
                 "    with open(name + '.part', 'w', encoding='utf-8') as note:\n"
                 "        note.write(str(value()))\n"
                 "    os.rename(name + '.part', name)\n")
PROMPT = "terminal-of-the-test> "
CHANGING = {"status": "CREATE_IN_PROGRESS", "outputs": {}, "polls_left": 10 ** 6, "then": "CREATE_COMPLETE"}
TEMPLATE_MAY_RUN = "The build that prints the CDK bootstrap template may be running in your AWS account"
TEMPLATE_LOOK = "To look at it: aws codebuild list-builds-for-project --project-name hamh-setup-runner-build --sort-order DESCENDING"


def bash_script(text: str, *args: str, **more) -> subprocess.CompletedProcess:
    """`text` as a script file under the bash of the tests, with `args` as its arguments. The text of such a script holds command substitutions, and it is
    never put on a command line."""
    with tempfile.TemporaryDirectory() as folder:
        script = Path(folder) / "script.sh"
        script.write_text(text, encoding="utf-8")
        return subprocess.run([BASH, str(script), *args], capture_output=True, text=True, check=False, timeout=limit(60), **more)  # nosec B603: argument list, no shell


class StopBase(LeftBase):
    def popen_with_hup_at_its_default(self, *args: str, **env: str) -> GroupProcess:
        """`setup.sh` as `popen` starts it, with SIGHUP at its default whatever this test runner was started with. A runner that was started detached (a job
        A test that sends a hang-up starts
        setup here (HUP_DEFAULT of test_setup_b804_lock_left.py, as the closed-terminal test there), so it is strict in every run."""
        wrapped = [sys.executable, "-c", HUP_DEFAULT]
        look = subprocess.run([*wrapped, sys.executable, "-c", HUP_LOOK], capture_output=True, text=True, check=False, timeout=limit(60))  # nosec B603: argument list, no shell
        self.assertEqual(look.stdout.strip(), "default", "TRIGGER PRESENT: a program started through the wrapper has SIGHUP at its default: " + look.stderr)
        return GroupProcess([*wrapped, BASH, str(self.repo / "setup.sh"), *args], env=self.env(**env), cwd=str(self.tmp), case=self, name="setup.sh")

    def held(self, proc, hold, at: str = "the build") -> None:
        """Waits until setup is held: in the pause between two looks (`hold` is what held_program("sleep") returned) or in one call of the AWS CLI (what
        held_call returned; a call that waits for its `armed` file is armed here). A signal of these tests is sent only after this."""
        if isinstance(hold, tuple):
            self.hold_in_the_pause(proc, hold, at)
            return
        hold.armed.touch()
        proc.wait_ready(hold.waiting.exists, 120.0, f"setup.sh to make the call that the test holds ({at})")

    def stopped_with_more_signals(self, proc, pause, call, at: str, first: int = signal.SIGINT, more: tuple = (signal.SIGINT, signal.SIGINT)) -> tuple:
        """The first signal while setup waits in the pause; the further ones while the stop's own call is held; then the call goes on. Answers the exit
        status, the output on one line and the calls of the AWS CLI that setup made after the first signal."""
        self.held(proc, pause, at)
        call.armed.touch()  # setup waits in the pause and makes no call: the next call that holds the words is the stop's own
        before = len(self.calls())
        os.killpg(proc.group, first)
        self.held(proc, call, "after the first signal")
        for sig in more:
            try:
                os.killpg(proc.group, sig)
            except ProcessLookupError:  # a setup that the signal before ended: the test fails on what it finds below
                pass
        call.go.touch()
        code, text = self.ended(proc, 120.0, "setup.sh to end after the signals")
        return code, " ".join(text.split()), self.calls()[before:]

    def assert_the_stop_made(self, calls: list, *operations: str) -> None:
        """The calls after the first signal are these operations, in this order, and each carried the time limits of a stop as its last arguments."""
        self.assertEqual([next((word for word in c if word in operations), " ".join(c[-6:])) for c in calls], list(operations), "the calls of the stop")
        for c in calls:
            self.assertEqual(c[-4:], STOP_LIMITS, f"a call of the stop carries the AWS CLI's time limits: {' '.join(c)}")


class StopTakesNoSignalCase(StopBase):
    """Repair 1: two more signals while setup stops change nothing of how it ends."""

    def test_r178b_more_ctrl_c_while_the_lock_goes_back_after_the_template_build_was_no_longer_followed(self) -> None:
        # rn_interrupted says that the build goes on and ends the run with exit 6; the lock records no build, so the EXIT handler gives it back. With the
        # EXIT handler taken off first and INT back at its default, the second Ctrl-C ended bash in the release, and the lock stayed.
        pause = self.held_program("sleep")
        call = self.held_call("delete-parameter", LOCK, armed=True)
        self.set_scenario(bootstrap_present=False, template_build={"hang": True})
        proc = self.popen(*self.ARGS, HAMH_SETUP_POLL_SECONDS="1")
        self.following(proc, starts=1)
        self.assertEqual(lock_lines(self.lock_now() or "").get("build"), "", "TRIGGER PRESENT: the lock is held while the template build runs, and it records no build")
        code, flat, calls = self.stopped_with_more_signals(proc, pause, call, "the build that prints the template")
        self.assertIsNone(self.lock_now(), "the lock is given back: " + flat[-600:])
        self.assertEqual(code, 6, flat)
        self.assertIn("Stopped following the build", flat)
        self.assertIn(RELEASED, flat)
        self.assertEqual([b["status"] for b in self.builds().values()], ["IN_PROGRESS"], "the build that prints the template runs on, and no other build was started")
        self.assert_the_stop_made(calls, "get-parameter", "delete-item", "delete-parameter")
        self.assertEqual(call.limits(), ("5", "15", "-"), "the held call carried the limits, and setup named no number of tries")

    def between_the_two_builds(self, pause, start=None):
        """A first setup in an account whose CDKToolkit stack someone else is still creating, up to its wait for that stack: the build that prints the template
        has ended, the lock is held and records no build, and the build of the stage has not been started. Setup has no handler of its own here. `start` is
        what starts setup (`popen`; a test that sends a hang-up names `popen_with_hup_at_its_default`)."""
        self.set_scenario(bootstrap_present=False, stacks={TOOLKIT: dict(CHANGING)})
        proc = (start or self.popen)(*self.ARGS, HAMH_SETUP_POLL_SECONDS="1")
        proc.wait_ready(lambda: SETTLING in " ".join(proc.text().split()), 120.0, "setup.sh to wait for the CDKToolkit stack after the build that prints the template")
        self.assertEqual(lock_lines(self.lock_now() or "").get("build"), "", "TRIGGER PRESENT: the lock is held between the two builds, and it records no build")
        self.assertEqual(len(self.builds()), 1, "TRIGGER PRESENT: the build of the stage has not been started")
        return proc

    def assert_the_first_signal_ended_setup_and_the_lock_went_back(self, code: int, flat: str, calls: list, first: int) -> None:
        self.assertIsNone(self.lock_now(), "the lock is given back: " + flat[-600:])
        self.assertEqual(code, -first, flat)
        self.assertIn(RELEASED, flat)
        self.assertNotIn("Stopped", flat, "TRIGGER PRESENT: setup has no handler of its own between the two builds")
        self.assertEqual(len(self.builds()), 1, "the build of the stage was never started")
        self.assert_the_stop_made(calls, "get-parameter", "delete-item", "delete-parameter")

    def test_r178b_more_ctrl_c_while_the_exit_handler_gives_the_lock_back_between_the_two_builds(self) -> None:
        pause = self.held_program("sleep")
        call = self.held_call("delete-parameter", LOCK, armed=True)
        proc = self.between_the_two_builds(pause)
        code, flat, calls = self.stopped_with_more_signals(proc, pause, call, "the CDKToolkit stack")
        self.assert_the_first_signal_ended_setup_and_the_lock_went_back(code, flat, calls, signal.SIGINT)

    def test_r178b_a_hangup_and_a_sigterm_while_the_exit_handler_gives_the_lock_back_after_a_sigterm(self) -> None:
        pause = self.held_program("sleep")
        call = self.held_call("get-parameter", LOCK, armed=True)  # the read that checks whose lock it is, the first call of the release
        proc = self.between_the_two_builds(pause, start=self.popen_with_hup_at_its_default)
        code, flat, calls = self.stopped_with_more_signals(proc, pause, call, "the CDKToolkit stack", first=signal.SIGTERM, more=(signal.SIGHUP, signal.SIGTERM))
        self.assert_the_first_signal_ended_setup_and_the_lock_went_back(code, flat, calls, signal.SIGTERM)

    def test_r178b_more_ctrl_c_while_the_handler_of_the_lock_gives_it_back(self) -> None:
        # rn_lock_interrupted, the handler from the lock to the record of the build. Setup waits for a runner stack that someone else is still changing.
        pause = self.held_program("sleep")
        call = self.held_call("delete-parameter", LOCK, armed=True)
        self.set_scenario(stacks={RUNNER: dict(CHANGING)})
        proc = self.popen(*self.ARGS, HAMH_SETUP_POLL_SECONDS="1")
        proc.wait_ready(lambda: SETTLING in " ".join(proc.text().split()), 120.0, "setup.sh to wait for the runner stack that is being changed")
        self.assertEqual(lock_lines(self.lock_now() or "").get("build"), "", "TRIGGER PRESENT: the lock is held, and it records no build")
        code, flat, calls = self.stopped_with_more_signals(proc, pause, call, "the runner stack")
        self.assertEqual(code, 6, flat)
        self.assertIn("Stopped before the build was recorded (you stopped it).", flat)
        self.assertIn("No build of the stage was started. The stage is unchanged.", flat)
        self.assertIn(RELEASED, flat)
        self.assertIn("again to go on.", flat, "the handler said its last line")
        self.assertIsNone(self.lock_now(), "the lock is given back")
        self.assertEqual(self.count_calls("codebuild", "start-build"), 0, "no build was started")
        self.assert_the_stop_made(calls, "get-parameter", "delete-item", "delete-parameter")

    def test_r178b_a_hangup_and_ctrl_c_while_the_look_for_active_runs_is_stopped(self) -> None:
        # full_gate_interrupted: an update that waits for active runs
        self.deployed()
        self.commit_more()
        self.set_scenario(executions={MACHINE: RUNS})
        pause = self.held_program("sleep")
        call = self.held_call("delete-parameter", LOCK, armed=True)
        proc = self.popen_with_hup_at_its_default(*self.WAIT, HAMH_SETUP_RUN_POLL_SECONDS="1")
        proc.wait_ready(lambda: "Waiting for 2 active run(s)" in proc.text(), 120.0, "setup.sh to wait for the active runs")
        self.assertIsNotNone(self.lock_now(), "TRIGGER PRESENT: the lock is held while setup waits")
        code, flat, calls = self.stopped_with_more_signals(proc, pause, call, "the active runs", more=(signal.SIGHUP, signal.SIGINT))
        self.assertEqual(code, 4, flat)
        self.assertIn("Stopped while it looked for active runs (you stopped it).", flat)
        self.assertIn(TWO_SENTENCES, flat)
        self.assertIn(RELEASED, flat)
        self.assertIn("./setup.sh --update again to go on.", flat, "the handler said its last line")
        self.assertIsNone(self.lock_now(), "the lock is given back")
        self.assertFalse(self.runner_installed())
        self.assertEqual(self.stop_calls(), [], "no run is ever cancelled")
        self.assert_the_stop_made(calls, "get-parameter", "delete-item", "delete-parameter")

    def test_r178b_more_ctrl_c_while_a_run_that_stops_following_the_build_of_the_stage_says_its_lines(self) -> None:
        # rn_interrupted with the build of the lock: the lock stays with the build, and the lines say what the stage does with new runs meanwhile
        self.deployed()
        self.commit_more()
        self.set_scenario(build={"hang": True})
        pause = self.held_program("sleep")
        call = self.held_call("get-parameter", LOCK, armed=True)
        proc = self.popen(*self.UPDATE, HAMH_SETUP_POLL_SECONDS="1")
        self.following(proc)
        code, flat, calls = self.stopped_with_more_signals(proc, pause, call, "the build")
        self.assertEqual(code, 6, flat)
        fields = lock_lines(self.lock_now() or "")
        self.assertTrue(fields.get("build"), "the lock stays and names the build")
        self.assertEqual(self.builds()[fields["build"]]["status"], "IN_PROGRESS", "the build of the update runs on")
        self.assertIn("Stopped following the build", flat)
        self.assertIn("keeps running in your AWS account", flat)
        self.assertIn("The stage starts no new runs while this build deploys: the build renews the deploy lock by itself.", flat)
        self.assertNotIn("is released", flat, "nothing says that the lock is released")
        self.assertEqual(self.count_calls("codebuild", "stop-build"), 0, "the build is never cancelled")
        for c in calls:
            self.assertEqual(c[-4:], STOP_LIMITS, f"a call of the stop carries the AWS CLI's time limits: {' '.join(c)}")
        self.assertLessEqual(len(calls), 2, "the stop reads the lock at most twice")


class LocalRouteStopCase(StopBase):
    """Repair 1 on the local route (--build-on local): full_local_interrupted, the handler while scripts/deploy.sh runs on this machine."""

    ARGS_LOCAL = ("--full", "--build-on", "local", "--profile", "work", "--region", "us-east-1", "--yes", "--acknowledge-costs")
    # a deploy that has begun and does not end by itself: it waits in `sleep`, where the stand-in of the test holds it
    DEPLOY = '#!/bin/sh\necho "the stand-in deploy has begun"\nwhile :; do sleep 1; done\n'

    def local_checkout_with_the_toolchain(self) -> None:
        (self.repo / "scripts" / "deploy.sh").write_text(self.DEPLOY)
        (self.repo / "scripts" / "deploy.sh").chmod(0o755)
        (self.repo / "Cargo.toml").write_text("[workspace]\n")
        (self.repo / "crates" / "ham").mkdir(parents=True)
        (self.repo / "crates" / "ham" / "Cargo.toml").write_text('[package]\nname = "ham"\n')
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "local build files")
        for name in ("cargo-zigbuild", "zig", "node", "docker", "python3"):
            self.write_stub(name, "#!/bin/sh\nexit 0\n")
        self.write_stub("cargo", STUB_CARGO)

    def test_r178b_more_ctrl_c_while_a_stopped_local_deploy_gives_the_lock_back(self) -> None:
        self.local_checkout_with_the_toolchain()
        pause = self.held_program("sleep")
        call = self.held_call("delete-parameter", LOCK, armed=True)
        proc = self.popen(*self.ARGS_LOCAL, STUB_HAM_SOURCE=str(self.ham_source))
        proc.wait_ready(lambda: "the stand-in deploy has begun" in proc.text(), 120.0, "scripts/deploy.sh to run under the lock")
        self.assertEqual(lock_lines(self.lock_now() or "").get("route"), "local", "TRIGGER PRESENT: the lock of the local route is held while the deploy runs")
        code, flat, calls = self.stopped_with_more_signals(proc, pause, call, "the stand-in deploy")
        self.assertEqual(code, 6, flat)
        self.assertIn("Stopped (you stopped it) while scripts/deploy.sh was running on this machine.", flat)
        self.assertIn(RELEASED, flat)
        self.assertIn("Run ./setup.sh --full --build-on local to deploy again.", flat, "the handler said its last line")
        self.assertIsNone(self.lock_now(), "the lock is given back")
        self.assert_the_stop_made(calls, "get-parameter", "delete-item", "delete-parameter")


class StopBoundCase(StopBase):
    """Repair 1, the bound: a stop takes no signal, so its calls carry time limits, and an account that does not answer cannot keep it standing."""

    def test_r178b_a_stop_whose_account_does_not_answer_ends_by_the_time_limit_and_says_that_the_lock_stays(self) -> None:
        self.deployed()
        self.commit_more()
        self.set_scenario(executions={MACHINE: RUNS})
        pause = self.held_program("sleep")
        # the read of the release meets an account that does not answer: with the AWS CLI's time limits among its arguments the stand-in ends the way the
        # CLI ends when its read limit runs out; without them it holds, as the CLI's default of minutes would
        call = self.held_call("get-parameter", LOCK, until="limit", armed=True)
        proc = self.popen(*self.WAIT, HAMH_SETUP_RUN_POLL_SECONDS="1")
        proc.wait_ready(lambda: "Waiting for 2 active run(s)" in proc.text(), 120.0, "setup.sh to wait for the active runs")
        self.held(proc, pause, "the active runs")
        call.armed.touch()
        before = len(self.calls())
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(call.limits(), ("5", "15", "-"), "the call of the stop carried 5 s to connect and 15 s to answer, and setup named no number of tries")
        self.assertEqual(done.returncode, 4, done.output)
        self.assertIsNotNone(self.lock_now(), "TRIGGER PRESENT: the account did not answer, so the lock is still in it")
        self.assertIn("Stopped while it looked for active runs (you stopped it).", flat)
        self.assertIn("Read timeout on endpoint URL", flat)
        self.assert_says_the_lock_stays(flat)
        self.assertEqual(len(self.calls()) - before, 0, "the one call of the stop never reached the account, and the stop made no other")


class StopKeepsTheCliTriesCase(StopBase):
    """A call of a stop keeps the AWS CLI's own tries. Setup gives it the two time limits and names no number of tries, so a release that the account
    throttles once is made again by the CLI, as in a run that is not stopping; with one try the lock stayed, and the stage started no runs for up to 30
    minutes. The stand-in AWS CLI of these tests answers a call once and never tries again by itself, so `cli_with_its_own_tries` of setup_full_support.py
    stands in front of it: it makes a call again that was answered with a throttling error while a try is left (AWS_MAX_ATTEMPTS when the call carries it,
    else three). These cases show what setup tells the CLI. That the AWS CLI tries again, how often, and how long it then takes, is the CLI's own doing: no
    stand-in shows it."""

    def throttled_once(self, operation: str, name: str) -> list:
        """The account answers the first `ssm <operation>` on the lock, from now on, with a throttling error, and every later one as it is."""
        return [{"match": f"ssm {operation} --name {LOCK}", "exit": 254, "times": 1, "stderr": THROTTLED.format(op=name)}]

    def tries_of_the_lock(self, notes, since: int = 0) -> list:
        """What the stand-in of the CLI's tries noted for the calls on the lock after its first `since` lines: (operation, tries made, AWS_MAX_ATTEMPTS)."""
        found = []
        for line in notes.read_text(encoding="utf-8").splitlines()[since:]:
            note = json.loads(line)
            if "ssm" in note["args"] and LOCK in note["args"]:
                found.append((note["args"][note["args"].index("ssm") + 1], note["tries"], note["named"]))
        return found

    def test_r192_a_throttled_delete_of_the_lock_is_made_again_when_a_failed_template_build_ends_setup(self) -> None:
        # No signal here: the build that prints the template fails, setup ends with exit 5, and the EXIT handler gives back the lock, which records no build.
        notes = self.cli_with_its_own_tries()
        self.set_scenario(bootstrap_present=False, faults=self.throttled_once("delete-parameter", "DeleteParameter"),
                          template_build={"final": "FAILED", "result": "fail", "failed_phase": "template", "detail": "the CDK could not print the bootstrap template: no network"})
        p = self.run_full(*self.ARGS)
        flat = " ".join(self.out(p).split())
        self.assertGreaterEqual(self.world()["faults_seen"].get("0", 0), 1, "TRIGGER PRESENT: the account answered a delete of the lock with a throttling error: " + flat[-600:])
        self.assertEqual(self.count_calls("codebuild", "start-build"), 1, "TRIGGER PRESENT: only the build that prints the template was started")
        self.assertEqual(p.returncode, 5, self.out(p))
        self.assertIsNone(self.lock_now(), "the lock is given back: " + flat[-600:])
        self.assertNotIn("could not be released", flat)
        self.assertIn(RELEASED, flat)
        self.assertEqual(self.tries_of_the_lock(notes)[-2:], [("get-parameter", 1, "-"), ("delete-parameter", 2, "-")],
                         "the release read the lock and deleted it; the delete took two tries, and setup named no number of tries")

    def test_r192_a_throttled_read_of_the_lock_is_made_again_when_ctrl_c_stops_the_look_for_active_runs(self) -> None:
        # full_gate_interrupted: the read that checks whose lock it is, the first call of the release, is throttled once
        notes = self.cli_with_its_own_tries()
        self.deployed()
        self.commit_more()
        self.set_scenario(executions={MACHINE: RUNS})
        pause = self.held_program("sleep")
        proc = self.popen(*self.WAIT, HAMH_SETUP_RUN_POLL_SECONDS="1")
        proc.wait_ready(lambda: "Waiting for 2 active run(s)" in proc.text(), 120.0, "setup.sh to wait for the active runs")
        self.held(proc, pause, "the active runs")
        # setup waits in the pause and makes no call: the next read of the lock is the stop's own
        self.set_scenario(faults=self.throttled_once("get-parameter", "GetParameter"))
        noted = len(notes.read_text(encoding="utf-8").splitlines())
        before = len(self.calls())
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertGreaterEqual(self.world()["faults_seen"].get("0", 0), 1, "TRIGGER PRESENT: the account answered a read of the lock with a throttling error: " + flat[-600:])
        self.assertIsNone(self.lock_now(), "the lock is given back: " + flat[-600:])
        self.assertEqual(done.returncode, 4, done.output)
        self.assertIn("Stopped while it looked for active runs (you stopped it).", flat)
        self.assertNotIn("could not be released", flat)
        self.assertIn(RELEASED, flat)
        self.assertEqual(self.tries_of_the_lock(notes, noted), [("get-parameter", 2, "-"), ("delete-parameter", 1, "-")],
                         "the read took two tries, the delete one, and setup named no number of tries")
        for c in self.calls()[before:]:
            self.assertEqual(c[-4:], STOP_LIMITS, f"a call of the stop carries the AWS CLI's time limits: {' '.join(c)}")
        self.assertEqual(self.stop_calls(), [], "no run is ever cancelled")


class FirstMomentsCase(StopBase):
    """Repair 2: a signal that ends setup while the create of its lock is under way."""

    def assert_the_signal_ended_setup_and_the_lock_went_back(self, done, sig: int = signal.SIGINT) -> str:
        flat = " ".join(done.output.split())
        self.assertIsNone(self.lock_now(), "the lock is given back: " + flat[-600:])
        self.assertEqual(done.returncode, -sig, done.output)
        self.assertIn(RELEASED, flat)
        self.assertEqual(self.count_calls("codebuild", "start-build") - self.starts_before, 0, "no build was started")
        return flat

    def created_and_stopped(self, at: str, *args: str, sig: int = signal.SIGINT, start=None):
        self.starts_before = self.count_calls("codebuild", "start-build")
        call = self.held_call("put-parameter", LOCK, at=at, until="signal")
        proc = (start or self.popen)(*args)
        self.held(proc, call, "the create of its lock")
        self.assertIsNotNone(self.lock_now(), "TRIGGER PRESENT: the account took the write of the lock")
        self.assertNotIn("the deploy lock", proc.text(), "TRIGGER PRESENT: and setup has said nothing about the lock yet")
        return proc.interrupt(sig)

    def test_r192_a_term_signal_while_the_lock_is_created_ends_setup_with_status_143_and_gives_the_lock_back(self) -> None:
        # The status a shell shows for a signal in this moment is 128 plus the signal's number: setup has no handler here.
        done = self.created_and_stopped("taken", *self.ARGS, sig=signal.SIGTERM)
        self.assert_the_signal_ended_setup_and_the_lock_went_back(done, signal.SIGTERM)
        self.assertEqual(128 - done.returncode, 143, "the status a shell shows for a program that TERM ended")

    def test_r192_a_hangup_while_the_lock_is_created_ends_setup_with_status_129(self) -> None:
        # This case holds the status. Setup has a handler for a hang-up from before the create of its lock on (rn_lock_hangup); it gives the lock back
        # and then ends setup by the hang-up itself, so the status is the one of a setup without a handler. The lock's way back after one hang-up in this
        # moment is held by OneHangupCase below, and after a closed terminal by ClosedTerminalCase.
        done = self.created_and_stopped("taken", *self.ARGS, sig=signal.SIGHUP, start=self.popen_with_hup_at_its_default)
        self.assertEqual(done.returncode, -signal.SIGHUP, done.output)
        self.assertEqual(128 - done.returncode, 129, "the status a shell shows for a program that a hang-up ended")
        self.assertEqual(self.count_calls("codebuild", "start-build") - self.starts_before, 0, "no build was started")

    def test_r178b_ctrl_c_while_the_answer_to_the_create_of_the_lock_is_on_its_way_gives_the_lock_back(self) -> None:
        done = self.created_and_stopped("taken", *self.ARGS)
        self.assert_the_signal_ended_setup_and_the_lock_went_back(done)
        self.assertNotIn(RUNNER, self.world()["stacks"], "TRIGGER PRESENT: setup was stopped before it installed the runner")

    def test_r178b_ctrl_c_right_after_the_answer_to_the_create_of_the_lock_gives_the_lock_back(self) -> None:
        done = self.created_and_stopped("delivered", *self.ARGS)
        self.assert_the_signal_ended_setup_and_the_lock_went_back(done)

    def test_r178b_ctrl_c_while_the_lock_for_the_removal_of_a_left_runner_is_created_gives_the_lock_back(self) -> None:
        # rn_lease_take_soft: `./setup.sh --full` on a deployed stage removes the runner that an earlier setup left, under a lock that says deploys=no
        self.deployed()
        self.commit_more()
        self.set_scenario(runner_delete_fails=True)
        left = self.run_full(*self.UPDATE)
        self.assertEqual(left.returncode, 8, self.out(left))
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: the update left its runner")
        self.assertIsNone(self.lock_now(), "TRIGGER PRESENT: and gave its lock back")
        self.set_scenario(runner_delete_fails=False)
        done = self.created_and_stopped("taken", *self.ARGS)
        self.assert_the_signal_ended_setup_and_the_lock_went_back(done)
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: setup was stopped before it removed the runner")

    def test_r178b_ctrl_c_before_the_account_saw_the_create_of_the_lock_says_nothing_about_a_lock(self) -> None:
        self.starts_before = 0
        call = self.held_call("put-parameter", LOCK, at="before", until="signal")
        proc = self.popen(*self.ARGS)
        self.held(proc, call, "the create of its lock")
        self.assertIsNone(self.lock_now(), "TRIGGER PRESENT: the account has not seen the create")
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, -signal.SIGINT, done.output)
        self.assertIsNone(self.lock_now(), "no lock was made")
        self.assertNotIn("deploy lock", flat.split("Log of this run:")[-1], "nothing is said about a lock that was never there")
        self.assertEqual(self.lock_calls_since(0), [], "and nothing was written or deleted")


class TemplateBuildSaidCase(StopBase):
    """Repair 3: a run that is stopped while it starts the build that prints the bootstrap template says that this build may be running."""

    def test_r178b_ctrl_c_after_the_account_started_the_template_build_says_that_it_may_be_running_and_how_to_look(self) -> None:
        call = self.held_call("start-build", at="taken", until="signal")
        self.set_scenario(bootstrap_present=False)
        proc = self.popen(*self.ARGS, HAMH_SETUP_POLL_SECONDS="1")
        self.held(proc, call, "the start of the build that prints the template")
        self.assertEqual([b["status"] for b in self.builds().values()], ["IN_PROGRESS"], "TRIGGER PRESENT: the account started the build that prints the template")
        self.assertNotIn("Build started", proc.text(), "TRIGGER PRESENT: and setup has not read the answer")
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, 6, done.output)
        self.assertIn("Stopped before the build was recorded (you stopped it).", flat)
        self.assertIn("No build of the stage was started. The stage is unchanged.", flat)
        self.assertIn(TEMPLATE_MAY_RUN, flat)
        self.assertIn(TEMPLATE_LOOK, flat)
        self.assertNotIn("may have started", flat, "those are the words for a build of the stage, which keeps the lock")
        self.assertIsNone(self.lock_now(), "the lock is given back")
        self.assertIn(RELEASED, flat)
        self.assertEqual([b["status"] for b in self.builds().values()], ["IN_PROGRESS"], "the build that prints the template runs on, and no other build was started")

    def test_r178b_ctrl_c_before_any_build_is_started_says_nothing_about_the_template_build(self) -> None:
        # the same handler, earlier: setup waits for a runner stack that someone else is still changing, and no start of a build is under way
        pause = self.held_program("sleep")
        self.set_scenario(bootstrap_present=False, stacks={RUNNER: dict(CHANGING)})
        proc = self.popen(*self.ARGS, HAMH_SETUP_POLL_SECONDS="1")
        proc.wait_ready(lambda: SETTLING in " ".join(proc.text().split()), 120.0, "setup.sh to wait for the runner stack that is being changed")
        self.held(proc, pause, "the runner stack")
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, 6, done.output)
        self.assertIn("No build of the stage was started. The stage is unchanged.", flat)
        self.assertNotIn("may be running", flat)
        self.assertIsNone(self.lock_now(), "the lock is given back")


class Terminal:
    """An interactive bash that leads a session at a pseudo terminal, as the shell of a terminal window does. What `type` writes runs as that shell's
    foreground job. `take_away` closes the terminal as a closed window does: the kernel hangs up the session's leader, that shell hangs up its jobs and
    ends, and the kernel hangs up the foreground group once more when the leader has ended. The shell is a GroupProcess, so the test's clean-up ends
    whatever is left of the session."""

    def __init__(self, case, env: dict, cwd: str) -> None:
        self.master, slave = pty.openpty()
        self._chunks: list = []
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self.proc = GroupProcess([sys.executable, "-c", TERMINAL_SHELL, os.ttyname(slave), BASH, "--norc", "--noprofile", "-i"],
                                 env=dict(env, PS1=PROMPT, HISTFILE="/dev/null"), cwd=cwd, case=case, name="the terminal's shell")
        self._reader = threading.Thread(target=self._pump, daemon=True)
        self._reader.start()
        case.addCleanup(self.take_away)
        try:
            self.wait_ready(lambda: PROMPT in self.text(), 60.0, "the terminal's shell to show its prompt")
        finally:
            os.close(slave)  # held until the shell has the terminal: a slave side that no process holds reads as a closed terminal on some systems

    def _pump(self) -> None:
        while not self._stop.is_set():
            try:
                ready, _, _ = select.select([self.master], [], [], 0.05)
                if ready:
                    data = os.read(self.master, 65536)
                    if not data:
                        return
                    with self._lock:
                        self._chunks.append(data)
            except OSError:  # every program at the terminal has ended
                return

    def text(self) -> str:
        with self._lock:
            return b"".join(self._chunks).decode("utf-8", "replace")

    def wait_ready(self, ready, seconds: float, what: str) -> float:
        """As GroupProcess.wait_ready for the terminal's shell; a wait that fails says what the terminal showed last."""
        try:
            return self.proc.wait_ready(ready, seconds, what)
        except AssertionError as error:
            raise AssertionError(f"{error}\nthe terminal showed last:\n{self.text()[-1500:]}") from None

    def type(self, line: str) -> None:
        os.write(self.master, (line + "\n").encode())

    def take_away(self) -> None:
        if self.master < 0:
            return
        self._stop.set()
        self._reader.join()
        os.close(self.master)
        self.master = -1

    def left(self) -> list:
        """The processes of the terminal's session that still run; none on a system without /proc."""
        return running(self.proc.group)


class ClosedTerminalCase(StopBase):
    """Ruling 201: a closed terminal while this run holds the lock gives the lock back.

    Each case starts setup as the foreground job of an interactive shell at a pseudo terminal (`Terminal`), holds it in one call, and closes the terminal.
    Setup then gets what a closed terminal window gives it: one hang-up from the terminal's shell and one from the kernel, a moment apart. With no
    handler for a hang-up, bash 5.2.15 lost the lock in 24 of 30 such runs at the create of the lock; bash 3.2.57 and 4.2.46 gave it back. So without the
    handler a case fails in most runs under bash 5.2 and passes under the older ones. That the handler is set at every place is held in every run by the
    pin of `HangupTrapTextCase`. (A look at /proc for a handler tells nothing: bash has its own handler for SIGHUP once an EXIT handler is set.) Each
    case holds the lock's way back, that setup ends by the hang-up (the handler sends it to itself after the release), that the lock is deleted once,
    and that no process of the session is left."""

    def closed(self, hold, at: str, *args: str, ready=None, **env: str) -> tuple:
        """Setup at a terminal, held in `hold`; then the terminal is closed. Answers setup's wait status and the operations on the lock after the close."""
        keeper, status = self.tmp / "status-keeper.py", self.tmp / "setup-status"
        keeper.write_text(STATUS_KEEPER, encoding="utf-8")
        term = Terminal(self, self.env(**env), str(self.tmp))
        term.type(" ".join(shlex.quote(word) for word in [sys.executable, "-I", str(keeper), str(status), BASH, str(self.repo / "setup.sh"), *args]))
        if ready is not None:
            term.wait_ready(lambda: ready(term), 120.0, f"setup.sh to get to {at}")
        self.held(term, hold, at)
        self.assertEqual(lock_lines(self.lock_now() or "").get("build"), "", "TRIGGER PRESENT: the lock is held, and it records no build: " + term.text()[-600:])
        before = len(self.normalized_calls())
        term.take_away()
        wait_for(status.exists, 120.0, "setup.sh to end after its terminal was closed")
        wait_for(lambda: not term.left(), 30.0, "every process of the terminal's session to end")
        return int(status.read_text(encoding="utf-8")), self.lock_calls_since(before)

    def assert_the_lock_went_back(self, code: int, lock_calls: list) -> None:
        self.assertIsNone(self.lock_now(), "the lock is given back after a closed terminal")
        self.assertEqual(lock_calls, ["delete-parameter"], "the lock was given back, once")
        self.assertEqual(code, -signal.SIGHUP, "setup ended by the hang-up")

    def test_r201_a_closed_terminal_while_the_create_of_the_lock_is_held_gives_the_lock_back(self) -> None:
        call = self.held_call("put-parameter", LOCK, at="taken", until="signal")
        self.assert_the_lock_went_back(*self.closed(call, "the create of its lock", *self.ARGS))
        self.assertEqual(self.count_calls("codebuild", "start-build"), 0, "no build was started")

    def test_r201_a_closed_terminal_while_setup_looks_at_a_stack_between_the_two_builds_gives_the_lock_back(self) -> None:
        self.set_scenario(bootstrap_present=False, stacks={TOOLKIT: dict(CHANGING)})
        call = self.held_call("describe-stacks", TOOLKIT, until="signal", armed=True)
        result = self.closed(call, "a look at the CDKToolkit stack between the two builds", *self.ARGS,
                             ready=lambda term: SETTLING in " ".join(term.text().split()), HAMH_SETUP_POLL_SECONDS="1")
        self.assert_the_lock_went_back(*result)
        self.assertEqual(len(self.builds()), 1, "the build of the stage was never started")

    def test_r201_a_closed_terminal_after_the_look_for_active_runs_gives_the_lock_back(self) -> None:
        # The look for active runs has a handler of its own for a hang-up (full_gate_interrupted). When the look has ended, the lock's handler is back.
        self.deployed()
        self.commit_more()
        call = self.held_call("cloudformation", "deploy", RUNNER, until="signal")
        starts = self.count_calls("codebuild", "start-build")
        self.assert_the_lock_went_back(*self.closed(call, "the install of the runner after its look for active runs", *self.UPDATE))
        self.assertEqual(self.count_calls("codebuild", "start-build"), starts, "this update started no build")


class OneHangupCase(StopBase):
    """Rulings 196 (c) and 201: ONE hang-up while this run holds the lock ends setup through the lock's handler for a hang-up (`rn_lock_hangup` of
    scripts/setup/runner.sh), and the lock goes back.

    Each case holds one call until a signal ends it (`held_call(..., until="signal")`), starts setup with SIGHUP at its default and sends ONE hang-up to
    setup's process group. The shell of a command substitution that waits for the AWS CLI sends that hang-up on to the whole group, so setup's own shell
    gets a second one a moment later. Without a handler, bash 5.2 from its patch 14 on ended at once at that second hang-up, before its EXIT handler had
    run, and lost the lock in 15 to 20 of 30 runs at each of the first four places; bash 3.2.57 and 4.2.46 gave it back. So without the handler a case
    fails in a part of the runs under bash 5.2 and passes under the older ones; the pin of `HangupTrapTextCase` holds in every run that the handler is
    set at every place."""

    def the_held_call(self, call, word: str) -> None:
        """The held call is among the processes and names `word` among its arguments, read from `ps`."""
        program = str(call.waiting)[: -len("-waiting")] + ".py"
        listing = subprocess.run(["ps", "-A", "-ww", "-o", "args="], capture_output=True, text=True, check=False, timeout=limit(60))  # nosec B603: argument list, no shell; B607: bare name of ps looked up on PATH, as the system has it
        held = [line for line in listing.stdout.splitlines() if program in line]
        self.assertTrue(held, "TRIGGER PRESENT: the held call is among the processes: " + listing.stderr[-300:])
        self.assertIn(word, held[0], "TRIGGER PRESENT: the held call is the one this case means")

    def hung_up(self, proc, call, at: str, word: str = "") -> str:
        """Holds setup in `call`, sends one hang-up to its process group and answers the output on one line once the lock went back as it should."""
        self.held(proc, call, at)
        self.the_held_call(call, word)
        self.assertEqual(lock_lines(self.lock_now() or "").get("build"), "", "TRIGGER PRESENT: the lock is held, and it records no build")
        return self.after_the_hangup(proc.interrupt(signal.SIGHUP))

    def after_the_hangup(self, done) -> str:
        """What one hang-up to the process group of a held setup came to (`done`). Answers the output on one line once the lock went back as it
        should."""
        flat = " ".join(done.output.split())
        self.assertIsNone(self.lock_now(), "the lock is given back after a hang-up: " + flat[-600:])
        self.assertEqual(done.returncode, -signal.SIGHUP, done.output)
        self.assertIn(RELEASED, flat)
        return flat

    def test_r196c_a_hangup_while_the_create_of_the_lock_is_held_gives_the_lock_back(self) -> None:
        call = self.held_call("put-parameter", LOCK, at="taken", until="signal")
        proc = self.popen_with_hup_at_its_default(*self.ARGS)
        self.hung_up(proc, call, "the create of its lock")
        self.assertEqual(self.count_calls("codebuild", "start-build"), 0, "no build was started")

    def test_r201_a_hangup_while_the_lock_for_the_removal_of_a_left_runner_is_created_gives_the_lock_back(self) -> None:
        # rn_lease_take_soft, the second take of the lock: `./setup.sh --full` on a deployed stage removes the runner that an earlier setup left
        self.deployed()
        self.commit_more()
        self.set_scenario(runner_delete_fails=True)
        left = self.run_full(*self.UPDATE)
        self.assertEqual(left.returncode, 8, self.out(left))
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: the update left its runner")
        self.assertIsNone(self.lock_now(), "TRIGGER PRESENT: and gave its lock back")
        self.set_scenario(runner_delete_fails=False)
        call = self.held_call("put-parameter", LOCK, at="taken", until="signal")
        proc = self.popen_with_hup_at_its_default(*self.ARGS)
        self.held(proc, call, "the create of its lock")
        self.assertEqual(lock_lines(self.lock_now() or "").get("deploys"), "no", "TRIGGER PRESENT: the account took the lock of the removal, which says deploys=no")
        self.after_the_hangup(proc.interrupt(signal.SIGHUP))
        self.assertTrue(self.runner_installed(), "TRIGGER PRESENT: setup was stopped before it removed the runner")

    def test_r196c_a_hangup_while_the_runner_is_installed_gives_the_lock_back(self) -> None:
        call = self.held_call("cloudformation", "deploy", RUNNER, until="signal")
        proc = self.popen_with_hup_at_its_default(*self.ARGS)
        self.hung_up(proc, call, "the install of the runner")
        self.assertEqual(self.count_calls("codebuild", "start-build"), 0, "no build was started")

    def test_r196c_a_hangup_while_setup_looks_at_a_stack_between_the_two_builds_gives_the_lock_back(self) -> None:
        call = self.held_call("describe-stacks", TOOLKIT, until="signal", armed=True)
        proc = StopTakesNoSignalCase.between_the_two_builds(self, None, start=self.popen_with_hup_at_its_default)
        flat = self.hung_up(proc, call, "a look at the CDKToolkit stack between the two builds")
        self.assertNotIn("Stopped", flat, "TRIGGER PRESENT: setup has no handler for Ctrl-C between the two builds")
        self.assertEqual(len(self.builds()), 1, "the build of the stage was never started")

    def test_r201_ctrl_c_and_a_hangup_in_the_same_moment_between_the_two_builds_give_the_lock_back(self) -> None:
        # Between the two builds setup has no handler for Ctrl-C: Ctrl-C ends bash, which starts the EXIT handler. A hang-up that is due in that moment
        # runs its handler before the EXIT handler's first line. With a handler that only ended the run, the lock stayed in 40 of 100 runs with a hang-up
        # 1 ms after Ctrl-C. Here setup's whole process group is stopped, gets both signals, and goes on: both are due when its shell runs again.
        call = self.held_call("describe-stacks", TOOLKIT, until="signal", armed=True)
        proc = StopTakesNoSignalCase.between_the_two_builds(self, None, start=self.popen_with_hup_at_its_default)
        self.held(proc, call, "a look at the CDKToolkit stack between the two builds")
        self.assertEqual(lock_lines(self.lock_now() or "").get("build"), "", "TRIGGER PRESENT: the lock is held, and it records no build")
        before = len(self.normalized_calls())
        signals_while_stopped(proc.group, signal.SIGINT, signal.SIGHUP, group=True)
        code, text = self.ended(proc, 120.0, "setup.sh to end after Ctrl-C and a hang-up")
        flat = " ".join(text.split())
        self.assertIsNone(self.lock_now(), "the lock is given back: " + flat[-600:])
        self.assertEqual(self.lock_calls_since(before), ["delete-parameter"], "the lock was given back, once")
        self.assertIn(code, (-signal.SIGINT, -signal.SIGHUP, 128 + signal.SIGHUP), "setup ended by Ctrl-C, by the hang-up, or with the handler's last exit: " + flat[-300:])
        self.assertEqual(len(self.builds()), 1, "the build of the stage was never started")

    def test_r196c_a_hangup_while_the_follow_of_the_template_build_reads_its_phases_gives_the_lock_back(self) -> None:
        # rn_progress reads the phases in a command substitution of its own, not through aws_run
        call = self.held_call("s3", "cp", "-", until="signal", armed=True)
        self.set_scenario(bootstrap_present=False, template_build={"hang": True})
        proc = self.popen_with_hup_at_its_default(*self.ARGS, HAMH_SETUP_POLL_SECONDS="1")
        self.following(proc, starts=1)
        self.hung_up(proc, call, "the read of the phases of the build that prints the template", word="phases.jsonl")
        self.assertEqual([b["status"] for b in self.builds().values()], ["IN_PROGRESS"], "the build that prints the template runs on, and no other build was started")

    def test_r201_a_hangup_while_the_follow_of_the_template_build_reads_its_log_lines_gives_the_lock_back(self) -> None:
        # rn_logs reads the new lines of the build's log in a command substitution of its own, at every look of the follow
        call = self.held_call("logs", "get-log-events", until="signal", armed=True)
        self.set_scenario(bootstrap_present=False, template_build={"hang": True})
        proc = self.popen_with_hup_at_its_default(*self.ARGS, HAMH_SETUP_POLL_SECONDS="1")
        self.following(proc, starts=1)
        self.hung_up(proc, call, "the read of the log lines of the build that prints the template", word="get-log-events")
        self.assertEqual([b["status"] for b in self.builds().values()], ["IN_PROGRESS"], "the build that prints the template runs on, and no other build was started")

    def test_r201_a_hangup_while_a_stopped_look_for_active_runs_gives_the_lock_back(self) -> None:
        # full_gate_stop puts INT and TERM back to their default before it gives the lock back. A hang-up keeps a handler there: the lock's own.
        # The look for the plan finds no run, and the look under the lock finds two: an update that deploys nothing and gives its lock back.
        self.deployed()
        self.commit_more()
        self.looks([], RUNS)
        plan = self.held_call("stepfunctions", "list-executions")
        look = self.held_call("stepfunctions", "list-executions", armed=True)
        read = self.held_call("get-parameter", LOCK, until="signal", armed=True)
        proc = self.popen_with_hup_at_its_default(*self.UPDATE)
        self.held(proc, plan, "its look for active runs for the plan")
        self.assertIsNone(self.lock_now(), "TRIGGER PRESENT: the look for the plan comes before the lock")
        look.armed.touch()
        plan.go.touch()
        proc.wait_ready(look.waiting.exists, 120.0, "setup.sh to look for active runs under its lock")
        self.assertEqual(lock_lines(self.lock_now() or "").get("build"), "", "TRIGGER PRESENT: the lock is held, and it records no build")
        read.armed.touch()
        look.go.touch()
        proc.wait_ready(read.waiting.exists, 120.0, "the stopped update to read its lock before it gives it back")
        self.after_the_hangup(proc.interrupt(signal.SIGHUP))
        self.assertEqual(self.stop_calls(), [], "no run is ever cancelled")


class HangupIgnoredCase(StopBase):
    """A setup that was started with SIGHUP ignored (by nohup, as a detached job). Bash can neither handle nor ignore anew a signal that was ignored
    when it started, so the lock's handler for a hang-up does nothing there, and says nothing: a hang-up is not taken and setup goes on, as it did
    before the handler."""

    def test_r201_a_setup_that_was_started_with_hangups_ignored_takes_none_and_goes_on(self) -> None:
        create = self.held_call("put-parameter", LOCK, at="taken")
        runner = self.held_call("cloudformation", "deploy", RUNNER, until="signal")
        proc = GroupProcess([sys.executable, "-c", HUP_IGNORED, BASH, str(self.repo / "setup.sh"), *self.ARGS], env=self.env(), cwd=str(self.tmp), case=self,
                            name="setup.sh")
        self.held(proc, create, "the create of its lock")
        os.killpg(proc.group, signal.SIGHUP)
        create.go.touch()
        self.held(proc, runner, "the install of the runner, after a hang-up that it did not take")
        self.assertEqual(lock_lines(self.lock_now() or "").get("build"), "", "setup went on and holds its lock")
        self.assertNotIn("rn_lock_hangup", proc.text(), "bash says nothing about the handler it could not set")
        done = proc.interrupt(signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, 6, done.output)
        self.assertIn("Stopped before the build was recorded", flat)
        self.assertIsNone(self.lock_now(), "Ctrl-C still stops it, and the lock is given back: " + flat[-600:])
        self.assertIn(RELEASED, flat)


class LockKeptAtTheStartCase(StopBase):
    """A run that ends while it starts the build of the stage leaves its lock to that build, and says so.

    From just before the call that starts the build of the stage until its answer is read (`RN_STARTING` of scripts/setup/runner.sh) the build may
    have started, and it carries the token of the lock: the EXIT handler of the lock (`rn_lock_on_exit`) keeps the lock for it. After Ctrl-C
    the function that stops the run says so (`rn_lock_interrupted`). After a hang-up nothing said it, on the screen or in the log of the run: the
    lock stayed, and nobody could read later why. The EXIT handler now writes one line to the log of the run whenever it keeps a lock for that
    reason, and says the same on the screen unless a function that stops the run has said it already.

    Each case holds the answer to the call that starts the build of the stage (`held_call(..., at="taken")`: the account has started the build),
    so the signal finds setup in that moment by state."""

    MAY_HAVE_STARTED = "The build may have started."
    KEPT_UNTIL_THE_COMMAND = ("This run ended while it started the build of the stage. The build may have started. The deploy lock stays, so the next run "
                              "finds that build and attaches to it instead of starting a second one. Run ")
    KEPT = KEPT_UNTIL_THE_COMMAND + "./setup.sh --full again to go on."

    def kept_lines(self) -> list:
        """The lines of the log of the newest run that say the lock was kept for a build whose start was under way, without their time."""
        logs = sorted((self.receipt_path().parent / "logs").glob("setup-*.log"))
        self.assertTrue(logs, "TRIGGER PRESENT: the run wrote a log")
        return [line.split(" ", 1)[1] for line in logs[-1].read_text(encoding="utf-8").splitlines() if self.MAY_HAVE_STARTED in line]

    def stopped_in_the_start(self, start, sig: int, *args: str) -> tuple:
        """Setup, started by `start` (with `args`, else as a first full setup), is held in the answer of the call that starts the build of the stage
        and gets `sig` there. Answers what the signal came to, the lock as it was when the signal was sent and the number of calls made until then."""
        builds = len(self.builds())
        call = self.held_call("codebuild", "start-build", at="taken", until="signal")
        proc = start(*(args or self.ARGS))
        self.held(proc, call, "the start of the build of the stage")
        lock = self.lock_now()
        self.assertEqual(lock_lines(lock or "").get("build"), "", "TRIGGER PRESENT: the lock is held, and it records no build")
        self.assertEqual([b["status"] for b in self.builds().values()][builds:], ["IN_PROGRESS"], "TRIGGER PRESENT: the account has started the build of the stage")
        self.assertEqual(self.kept_lines(), [], "TRIGGER PRESENT: nothing in the log of the run says yet that a lock was kept")
        before = len(self.normalized_calls())
        return proc.interrupt(sig), lock, before

    def test_b1016_a_hangup_while_the_build_of_the_stage_is_started_leaves_the_lock_and_says_so_on_the_screen_and_in_the_log(self) -> None:
        done, lock, before = self.stopped_in_the_start(self.popen_with_hup_at_its_default, signal.SIGHUP)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, -signal.SIGHUP, done.output)
        self.assertEqual(self.lock_now(), lock, "the lock stays as it was, for the build that has started")
        self.assertEqual(self.lock_calls_since(before), [], "nothing wrote or deleted the lock")
        self.assertNotIn("is released", flat)
        self.assertEqual(self.kept_lines(), [self.KEPT], "the log of the run says once that the lock stays, why, and what to do next")
        self.assertEqual(flat.count(self.KEPT), 1, "the screen says the same once, while it is there")

    def test_b1016_the_line_of_an_update_that_ended_names_the_command_of_the_update(self) -> None:
        # the command at the end of the line is the one the run was started with: a line that always named the first setup sent the reader of an
        # update's log to the wrong command
        self.deployed()
        self.commit_more()
        done, lock, _ = self.stopped_in_the_start(self.popen_with_hup_at_its_default, signal.SIGHUP, *self.UPDATE)
        self.assertEqual(done.returncode, -signal.SIGHUP, done.output)
        self.assertEqual(self.lock_now(), lock, "the lock stays as it was, for the build that has started")
        self.assertEqual(self.kept_lines(), [self.KEPT_UNTIL_THE_COMMAND + "./setup.sh --update again to go on."])

    def test_b1016_ctrl_c_while_the_build_of_the_stage_is_started_says_it_once_on_the_screen_and_writes_it_to_the_log(self) -> None:
        done, lock, _ = self.stopped_in_the_start(self.popen, signal.SIGINT)
        flat = " ".join(done.output.split())
        self.assertEqual(done.returncode, 6, done.output)
        self.assertIn("Stopped before the build was recorded (you stopped it).", flat)
        self.assertEqual(self.lock_now(), lock, "the lock stays as it was, for the build that has started")
        self.assertEqual(flat.count(self.MAY_HAVE_STARTED), 1, "the function that stops the run has said it: the EXIT handler does not say it a second time")
        self.assertNotIn(self.KEPT, flat)
        self.assertEqual(self.kept_lines(), [self.KEPT], "the log of the run says once that the lock stays, why, and what to do next")

    def test_b1016_a_hangup_while_the_lock_goes_back_writes_nothing_about_a_kept_lock(self) -> None:
        # the other way out of the EXIT handler: a lock without a build, and no start of a build under way, goes back, and no line says that it was kept
        call = self.held_call("cloudformation", "deploy", RUNNER, until="signal")
        proc = self.popen_with_hup_at_its_default(*self.ARGS)
        self.held(proc, call, "the install of the runner")
        done = proc.interrupt(signal.SIGHUP)
        flat = " ".join(done.output.split())
        self.assertIsNone(self.lock_now(), "the lock is given back: " + flat[-600:])
        self.assertIn(RELEASED, flat)
        self.assertNotIn(self.MAY_HAVE_STARTED, flat)
        self.assertEqual(self.kept_lines(), [])


class HangupTrapTextCase(unittest.TestCase):
    """Ruling 201: the lock's trap for a hang-up as bash runs it. The cases run setup's own handler (`rn_lock_hangup`, read from scripts/setup/runner.sh)
    in a small script, with a stand-in for `rn_lock_on_exit` that says when it releases.

    The text of the trap (`RN_LOCK_HANGUP_TRAP`) has two lines: the handler's name, and a closing parenthesis. Bash 5.2 scans every command substitution
    it expands with its parser, and that scan begins by running the traps that are due while its own state stands. A text that is the handler's name
    alone ends there with `unexpected EOF while looking for matching )`: the handler is not run, and setup went on with a failed scan (one hang-up at a
    drawn moment between the two builds: 3 of 1,000 runs ended with exit status 1 and the lines of an unrelated failure, and 2 hang-ups were not taken).
    `scan` makes that state on purpose: the script sends itself a hang-up from inside the first of two command substitutions of one word, so the trap is
    due when bash scans the second.

    The handler makes the release itself. A hang-up can become due in the moment another end has just started the EXIT handler; bash then runs the
    hang-up's handler before the EXIT handler's first line, an exit there ends the EXIT handler that was in progress, and bash starts no EXIT handler a
    second time. `at_the_exit` makes that moment on purpose: the script is stopped while it collects a command substitution, gets a TERM signal and a
    hang-up while it is stopped, and goes on."""

    RUNNER_SH = REPO / "scripts" / "setup" / "runner.sh"
    FULL_SH = REPO / "scripts" / "setup" / "full.sh"
    # as rn_lock_on_exit: no further signal, the EXIT handler off, then the release
    HEAD = ('rn_lock_on_exit() { trap \'\' INT TERM HUP; trap - EXIT; echo "the release ran"; }\n'
            '%s\n'
            'trap rn_lock_on_exit EXIT\n'
            'trap "$1" HUP\n')
    SCAN = 'word="$(kill -HUP $$)$(echo second)"\necho "bash went on: [$word]"\n'
    # The substitution's shell stops the script's own shell and then waits a few seconds: the script is collecting the substitution when it goes on.
    # Bash 5.2 takes the two signals there at once; an older bash takes them when the substitution has ended, so the wait is short.
    AT_THE_EXIT = 'word="$(kill -STOP $$; sleep 5)"\necho "bash went on"\n'
    # Where the lines of the lock's trap for a hang-up stand: for every time the line is in the file, in the order of the file, the function
    # it stands in, the statement before it and the statement after it. A statement is a line that is neither blank nor a comment, without its indent.
    # The four lines that set the handler stand right behind the EXIT handler and before the create of the lock (both takes), right behind the look
    # for active runs and where that look stops the update before the lock goes back; the two that take it off stand right behind the EXIT
    # handler's own take-off; the third `trap - HUP` is the handler's own. A line that is moved, also behind the answer of the call next to it,
    # changes one of these texts.
    SET = 'trap "$RN_LOCK_HANGUP_TRAP" HUP'
    OFF = "trap - HUP"
    # issue 1329, part c: the create of the lock goes through rn_lock_put, the one writer of the lock parameter, which copies it into the lock item
    CREATE = 'if rn_lock_put "$(rn_lock_value "")" take; then'
    PLACES = (
        ("runner.sh", SET, [("rn_lease_take", "trap rn_lock_on_exit EXIT", CREATE), ("rn_lease_take_soft", "trap rn_lock_on_exit EXIT", CREATE)]),
        ("runner.sh", OFF, [("rn_lease_take", "trap - EXIT", "case $AWS_ERR in"), ("rn_lease_take_soft", "trap - EXIT", "case $AWS_ERR in"),
                            ("rn_lock_hangup", "rn_lock_on_exit", "kill -HUP $$")]),
        ("full.sh", SET, [("full_runs_gate", 'full_gate_own "$poll"', 'trap "$RN_LOCK_INTERRUPTED_TRAP" INT TERM'),
                          ("full_gate_stop", "trap - INT TERM", "rn_lease_release quiet")]),
    )

    @staticmethod
    def places(source: str, line: str) -> list:
        """Where `line` stands in `source`, once for each time it is there: (the function, the statement before it, the statement after it)."""
        statements, function = [], ""
        for text in source.splitlines():
            started = re.match(r"([a-z_0-9]+)\(\) \{", text)
            function = started.group(1) if started else function
            if text.strip() and not text.lstrip().startswith("#"):
                statements.append((function, text.strip()))
        last = len(statements) - 1
        return [(function, statements[n - 1][1] if n else "", statements[n + 1][1] if n < last else "")
                for n, (function, text) in enumerate(statements) if text == line]

    def runner(self) -> str:
        return self.RUNNER_SH.read_text(encoding="utf-8")

    def trap_text(self) -> str:
        found = re.findall(r"^RN_LOCK_HANGUP_TRAP='([^']*)'$", self.runner(), re.M)
        self.assertEqual(len(found), 1, "runner.sh sets RN_LOCK_HANGUP_TRAP once, in single quotes")
        return found[0]

    def handler(self) -> str:
        found = re.search(r"(?ms)^rn_lock_hangup\(\) \{\n.*?^\}$", self.runner())
        self.assertIsNotNone(found, "runner.sh has the handler rn_lock_hangup")
        return found.group(0)

    def script(self, folder: str, body: str) -> list:
        path = Path(folder) / "trap.sh"
        path.write_text(self.HEAD % self.handler() + body, encoding="utf-8")
        return [sys.executable, "-c", HUP_DEFAULT, BASH, str(path)]

    def scan(self, text: str) -> subprocess.CompletedProcess:
        with tempfile.TemporaryDirectory() as folder:
            return subprocess.run([*self.script(folder, self.SCAN), text], capture_output=True, text=True, check=False,  # nosec B603: argument list, no shell
                                  stdin=subprocess.DEVNULL, timeout=limit(60))

    def at_the_exit(self, text: str) -> tuple:
        """The script is stopped from inside a command substitution it collects; while it is stopped it gets a TERM signal and a hang-up, so both are
        due when it goes on. Answers its wait status, what it printed and its error text."""
        with tempfile.TemporaryDirectory() as folder:
            code, out, err = run_script_that_stops_itself([*self.script(folder, self.AT_THE_EXIT), text], signal.SIGTERM, signal.SIGHUP)
        return code, out.split("\n")[:-1], err.strip()

    def test_r201_the_text_of_the_trap_is_the_handlers_name_and_a_closing_parenthesis_on_a_second_line(self) -> None:
        self.assertEqual(self.trap_text(), "rn_lock_hangup\n)")
        runner, full = self.runner(), self.FULL_SH.read_text(encoding="utf-8")
        self.assertEqual((runner.count('trap "$RN_LOCK_HANGUP_TRAP" HUP\n'), full.count('trap "$RN_LOCK_HANGUP_TRAP" HUP\n')), (2, 2),
                         "the trap is set before the create of the lock in both takes, at the end of the look for active runs and where that look stops the update")
        self.assertEqual(re.findall(r"(?m)^\s*trap rn_lock_hangup\b.*$", runner + full), [], "nothing sets the trap with the handler's name alone")
        self.assertEqual(len(re.findall(r"(?m)^ +RN_LOCK_MAYBE=0\n +trap - EXIT\n +trap - HUP\n", runner)), 2,
                         "a create of the lock that was answered with an error takes both handlers off, in both takes")
        self.assertEqual([line.strip() for line in self.handler().splitlines()[1:-1]],
                         ["trap '' HUP INT TERM", "trap - EXIT", "rn_lock_on_exit", "trap - HUP", "kill -HUP $$", "exit 129"],
                         "the handler takes no further signal, makes the release and ends the run by the hang-up: it never returns, so bash never reads "
                         "the second line of the text in its usual state")
        for name, line, places in self.PLACES:
            self.assertEqual(self.places(runner if name == "runner.sh" else full, line), places,
                             f"where `{line}` stands in scripts/setup/{name}: the function, the statement before it and the statement after it")

    def test_b1016_the_reader_of_a_place_names_the_function_and_the_statements_around_a_line(self) -> None:
        # the reader itself, on a text of this test: comments and blank lines are no statements, a line is found each time it is there, and a line
        # that is moved behind the call next to it gets other neighbours
        source = ("first() {\n  one\n  # a comment\n\n  the line\n  if a call; then\n    two\n  fi\n}\n"
                  "second() { three; }\nthe line\n")
        self.assertEqual(self.places(source, "the line"), [("first", "one", "if a call; then"), ("second", "second() { three; }", "")])
        moved = source.replace("  the line\n  if a call; then\n", "  if a call; then\n    the line\n", 1)
        self.assertEqual(self.places(moved, "the line")[0], ("first", "if a call; then", "two"))
        self.assertEqual(self.places(source, "no such line"), [])

    def test_r201_a_trap_that_is_due_while_bash_scans_a_command_substitution_runs_the_handler(self) -> None:
        done = self.scan(self.trap_text())
        self.assertEqual((done.returncode, done.stdout.split("\n")[:-1], done.stderr.strip()), (-signal.SIGHUP, ["the release ran"], ""),
                         "the handler ran, the release was made once, and the script ended by the hang-up")

    def test_r201_the_fault_of_bash_5_2_is_the_one_the_second_line_answers(self) -> None:
        # TRIGGER PRESENT for the case above, where the bash that runs setup here has the fault (GNU bash 5.2.15 and 5.2.37 have it; 3.2.57, 4.2.46 and
        # 5.3.0 do not): with the handler's name alone the handler is not run, bash says why, and the script goes on to its own end. A bash without the
        # fault runs the handler with the name alone as well, and this case then holds only that.
        done = self.scan("rn_lock_hangup")
        if done.returncode == -signal.SIGHUP:
            self.assertEqual((done.stdout.split("\n")[:-1], done.stderr.strip()), (["the release ran"], ""),
                             "this bash runs a trap that is due in a scan with the handler's name alone too")
        else:
            self.assertIn("unexpected EOF while looking for matching", done.stderr)
            self.assertIn("bash went on", done.stdout, "the handler was not run and the script went on")

    def test_r201_a_hangup_that_is_due_when_the_exit_handler_starts_still_gives_the_lock_back(self) -> None:
        # The TERM signal ends bash through its own way out, which starts the EXIT handler; the hang-up is due at that moment. Its handler runs before the
        # EXIT handler's first line. A handler that only ended the run there ended the EXIT handler with it, and the release was never made.
        code, out, err = self.at_the_exit(self.trap_text())
        self.assertEqual(out, ["the release ran"], f"the release was made, once (wait status {code}; error text: {err})")
        self.assertIn(code, (-signal.SIGTERM, -signal.SIGHUP, 128 + signal.SIGHUP), "the script ended by the TERM signal, by the hang-up, or with the handler's last exit")
        self.assertEqual(err, "")


class InterruptTrapTextCase(unittest.TestCase):
    """Issue 1008: the handlers of setup for Ctrl-C and a TERM signal as bash runs them while it scans a command substitution. Bash 5.2 runs a trap that
    is due at the start of that scan, in the scan's state, so the text of the trap is read as the inside of a command substitution. A text that is the
    handler's name alone ends there with `unexpected EOF while looking for matching )`: the handler is not run and setup goes on. In the measurement of
    the stretch from the lock to the template build this ended a run with exit 1, the line `runner.sh: interrupt trap: line 2: unexpected EOF ...` and an
    unrelated failure, and the lock was gone without the line that says so. The text of the trap for a hang-up (`RN_LOCK_HANGUP_TRAP`) has a second line
    with a closing parenthesis for that reason (`HangupTrapTextCase`); the four handlers for INT and TERM need it as well.

    Every line of scripts/setup/runner.sh and scripts/setup/full.sh that sets one of those handlers is run here as it stands, after the two files are
    sourced, with a stand-in for each handler that says which one ran and ends the script with exit 6, as each real handler ends the run. Then the script
    sends itself the signal from inside the first of two command substitutions of one word, so the trap is due when bash scans the second."""

    LIB_SH = REPO / "scripts" / "setup" / "lib.sh"
    RUNNER_SH = REPO / "scripts" / "setup" / "runner.sh"
    FULL_SH = REPO / "scripts" / "setup" / "full.sh"
    HANDLERS = ("rn_lock_interrupted", "rn_interrupted", "full_gate_interrupted", "full_local_interrupted")
    # a line that sets a handler for INT and TERM (with HUP for the look for active runs): `trap <name or "$VARIABLE"> INT TERM [HUP]`
    SETS = re.compile(r'(?m)\btrap ("\$[A-Z_]+"|[a-z_]+) (INT TERM(?: HUP)?)[ \t]*$')
    BODY = ('source "$1"\nsource "$2"\nsource "$3"\n'
            '%s\n'
            '%s\n'
            'word="$(kill -%s $$)$(echo second)"\n'
            'echo "bash went on: [$word]"\n')

    def places(self) -> list:
        """Each line that sets one of the handlers: (the file, the trap command as it stands there)."""
        found = []
        for path in (self.RUNNER_SH, self.FULL_SH):
            for match in self.SETS.finditer(path.read_text(encoding="utf-8")):
                found.append((path.name, match.group(0).strip()))
        return found

    def stand_ins(self) -> str:
        return "\n".join(f'{name}() {{ echo "HANDLED {name}"; exit 6; }}' for name in self.HANDLERS)

    def run_place(self, command: str, sig: str) -> subprocess.CompletedProcess:
        return bash_script(self.BODY % (self.stand_ins(), command, sig), str(self.LIB_SH), str(self.RUNNER_SH), str(self.FULL_SH))

    def test_issue1008_the_six_lines_that_set_a_handler_for_ctrl_c_are_found(self) -> None:
        # the reader of the places: two takes of the lock's handler in runner.sh (after the create, before the start of a build), the follow of a build, the
        # look for active runs with its end where the lock's handler comes back, and the local deploy
        self.assertEqual(sorted(name for name, _ in self.places()), ["full.sh"] * 3 + ["runner.sh"] * 3, self.places())

    def test_issue1008_no_line_sets_one_of_the_handlers_with_its_name_alone(self) -> None:
        # a line that the reader above does not find (the signals in another order, another signal first) must not set a handler by its name either
        name_alone = re.compile(r"(?m)^\s*[^#\n]*\btrap +[\"']?(%s)[\"']? " % "|".join(self.HANDLERS))
        for path in (self.RUNNER_SH, self.FULL_SH):
            with self.subTest(file=path.name):
                self.assertEqual([m.group(0).strip() for m in name_alone.finditer(path.read_text(encoding="utf-8"))], [])

    def test_issue1008_ctrl_c_or_a_term_signal_that_is_due_while_bash_scans_a_command_substitution_runs_the_handler(self) -> None:
        for name, command in self.places():
            for sig in ("INT", "TERM"):
                with self.subTest(file=name, line=command, signal=sig):
                    done = self.run_place(command, sig)
                    self.assertEqual(done.returncode, 6, f"the handler ended the script: {done.stdout!r} {done.stderr!r}")
                    self.assertEqual(len(done.stdout.splitlines()), 1, done.stdout)
                    self.assertTrue(done.stdout.startswith("HANDLED "), done.stdout)
                    self.assertNotIn("bash went on", done.stdout)
                    self.assertEqual(done.stderr.strip(), "", "bash read the whole text of the trap in the state of the scan")

    def test_issue1008_the_fault_of_bash_5_2_is_the_one_the_second_line_answers(self) -> None:
        # TRIGGER PRESENT for the case above: with the handler's name alone, a bash with the fault does not run the handler and goes on. A bash without the
        # fault runs it with the name alone too, and this case then holds only that.
        done = self.run_place("trap rn_interrupted INT TERM", "INT")
        if done.returncode == 6:
            self.assertEqual(done.stdout.splitlines(), ["HANDLED rn_interrupted"])
        else:
            self.assertIn("unexpected EOF while looking for matching", done.stderr)
            self.assertIn("bash went on", done.stdout)


class NoLockAtTheStartCase(unittest.TestCase):
    """A small point of the check: the EXIT handler of the lock (`rn_lock_on_exit`, read from scripts/setup/runner.sh) in a small
    script, while the start of the build of the stage is under way (`RN_STARTING` is 1). The line that says the lock stays is for a lock this run
    holds. A run that holds no lock, and a run under a lock of the earlier format, write nothing about a kept lock: no line in the log of the run
    and none on the screen, and they release nothing. The handler is run in three ways: called, as the EXIT handler of a script that ends with
    status 3, and from a function with the name of the lock's handler for a hang-up, which is the caller that shows the line on the screen.

    The stand-ins print what the handler does: `LOG <text>` for a line of the log of the run, `SCREEN <text>` for a line on the screen, `READ` for
    the read of a lock whose create was under way and `RELEASE` for the release of the lock."""

    RUNNER_SH = REPO / "scripts" / "setup" / "runner.sh"
    KEPT = LockKeptAtTheStartCase.KEPT
    SCRIPT = ('set -u\n'
              'log_line() { echo "LOG $*"; }\n'
              'detail() { echo "SCREEN $*"; }\n'
              'rn_retry_command() { printf "%%s" "./setup.sh --full"; }\n'
              'rn_lock_maybe_held() { echo "READ"; }\n'
              'rn_lease_release() { echo "RELEASE"; RN_RELEASE=released; }\n'
              'rn_release_said() { :; }\n'
              '%s\n'
              'rn_lock_hangup() { rn_lock_on_exit; }\n'
              'RN_LOCK_MAYBE=0; RN_LOCK_BUILD=""; RN_LOCK_BUSY=0; RN_RELEASE=none; SETUP_STOPPING=0\n'
              'RN_LOCK_HELD=$1; RN_LOCK_LEGACY=$2; RN_STARTING=$3\n'
              'case $4 in\n'
              '  exit) trap rn_lock_on_exit EXIT; exit 3 ;;\n'
              '  hangup) rn_lock_hangup; echo "RETURNED $?" ;;\n'
              '  *) rn_lock_on_exit; echo "RETURNED $?" ;;\n'
              'esac\n')
    CALLERS = ("call", "exit", "hangup")

    def handler(self) -> str:
        found = re.search(r"(?ms)^rn_lock_on_exit\(\) \{\n.*?^\}$", self.RUNNER_SH.read_text(encoding="utf-8"))
        self.assertIsNotNone(found, "runner.sh has the EXIT handler rn_lock_on_exit")
        return found.group(0)

    def ended(self, held: str, legacy: str, starting: str, caller: str) -> list:
        """What the handler did, as the lines of the stand-ins, for a run in that state."""
        done = bash_script(self.SCRIPT % self.handler(), held, legacy, starting, caller)
        self.assertEqual(done.stderr, "", "the handler reads no variable that is not set")
        self.assertEqual(done.returncode, 3 if caller == "exit" else 0, "the handler calls no exit: the status of the run stays what it was")
        lines = done.stdout.splitlines()
        if caller != "exit":
            self.assertEqual(lines[-1:], ["RETURNED 0"])
            lines = lines[:-1]
        return lines

    def test_b1020_a_run_that_holds_no_lock_or_a_lock_of_the_earlier_format_writes_nothing_about_a_kept_lock(self) -> None:
        for held, legacy, what in (("0", "0", "no lock held"), ("1", "1", "a lock of the earlier format"), ("0", "1", "no lock held, the earlier format noted")):
            for caller in self.CALLERS:
                with self.subTest(state=what, caller=caller):
                    self.assertEqual(self.ended(held, legacy, "1", caller), [], "no line in the log, none on the screen, no read and no release")

    def test_b1020_the_same_script_shows_the_line_for_a_lock_this_run_holds(self) -> None:
        # TRIGGER PRESENT for the case above: in the same script a lock that this run holds is kept for the build whose start was under way, and the
        # line is written to the log, and to the screen when the lock's handler for a hang-up called the handler
        for caller in self.CALLERS:
            with self.subTest(caller=caller):
                want = ["LOG " + self.KEPT] + (["SCREEN " + self.KEPT] if caller == "hangup" else [])
                self.assertEqual(self.ended("1", "0", "1", caller), want)
        # and without a start under way the same lock goes back, with no line about a kept lock
        lines = self.ended("1", "0", "0", "call")
        self.assertEqual(lines[:1], ["RELEASE"])
        self.assertEqual([line for line in lines if "may have started" in line], [])


class CallFunctionCase(unittest.TestCase):
    """`awsx` and `aws_run` of scripts/setup/lib.sh as a caller sees them. A stand-in that prints its arguments is the AWS CLI here."""

    LIB = REPO / "scripts" / "setup" / "lib.sh"
    HEAD = 'source "$1"\nAWS_CLI_PROG=/bin/echo\nREGION=us-east-1\nPROFILE_EFF=""\n'

    def lib(self, body: str) -> list:
        done = bash_script(self.HEAD + body, str(self.LIB))
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.splitlines()

    def test_r196c_awsx_itself_never_takes_the_place_of_a_shell(self) -> None:
        # the AWS CLI is a child of the shell that calls awsx, so an `aws` that is a shell function is found and the shell goes on after the call
        self.assertEqual(self.lib('x=$(awsx one; echo the shell went on)\nprintf "%s\\n" "$x"\n'), ["--region us-east-1 one", "the shell went on"])
        self.assertEqual(self.lib('PROFILE_EFF=work\nawsx one two\necho "setup went on $?"\n'), ["--profile work --region us-east-1 one two", "setup went on 0"])

    def test_r196c_aws_run_keeps_the_answer_the_error_text_and_the_status(self) -> None:
        # aws_run gives the answer, the error text and the status of the call, and the AWS CLI gets AWS_PAGER empty
        body = ('AWS_CLI_PROG="$2"\naws_run one two\nprintf "%s\\n" "rc=$AWS_RC" "out=$AWS_OUT" "err=$AWS_ERR"\n')
        with tempfile.TemporaryDirectory() as folder:
            program = Path(folder) / "cli"
            program.write_text('#!/bin/sh\necho "answer $* pager=[${AWS_PAGER-not set}]"\necho "error text" >&2\nexit 3\n', encoding="utf-8")
            program.chmod(0o755)
            done = bash_script("unset AWS_PAGER\n" + self.HEAD + body, str(self.LIB), str(program))
        self.assertEqual(done.stdout.splitlines(), ["rc=3", "out=answer --region us-east-1 one two pager=[]", "err=error text"], done.stderr)

    def test_r201_a_call_of_a_stop_carries_the_time_limits_in_a_command_substitution_too(self) -> None:
        self.assertEqual(self.lib('SETUP_STOPPING=1\nx=$(awsx one)\nprintf "%s\\n" "$x"\n'), ["--region us-east-1 one " + " ".join(STOP_LIMITS)])


class StopCoreLimitCase(unittest.TestCase):
    """Ruling 196 (e): while setup stops, its calls of the AWS CLI run with the core file size limit at 0. A call of a stop takes no INT, TERM or HUP, so
    Ctrl-\\ is the one key that ends a call that hangs past its limits, and a program that QUIT ends leaves a core file where the system keeps them:
    a file with what the call had in memory. A stand-in that prints its own limit is the AWS CLI here."""

    LIB = REPO / "scripts" / "setup" / "lib.sh"
    BODY = ('source "$1"\nAWS_CLI_PROG="$2"\nREGION=us-east-1\nPROFILE_EFF=""\n'
            'aws_run one\nprintf "%s\\n" "a run that goes on: $AWS_OUT" "setup itself, going on: $(ulimit -c)"\n'
            'SETUP_STOPPING=1\naws_run one\nprintf "%s\\n" "a run that stops: $AWS_OUT"\n'
            'printf "%s\\n" "setup itself: $(ulimit -c)"\n')

    def test_r196e_a_call_of_a_stop_runs_with_the_core_file_size_limit_at_zero(self) -> None:
        soft, hard = resource.getrlimit(resource.RLIMIT_CORE)
        if hard == 0:
            self.skipTest("this machine allows no core file at all (the hard limit is 0), so no call can show a limit above 0")
        want = hard if hard != resource.RLIM_INFINITY else 1 << 30

        def core_files_on() -> None:
            resource.setrlimit(resource.RLIMIT_CORE, (want, hard))

        with tempfile.TemporaryDirectory() as folder:
            program = Path(folder) / "cli"
            program.write_text("#!/bin/sh\nulimit -c\n", encoding="utf-8")
            program.chmod(0o755)
            done = bash_script(self.BODY, str(self.LIB), str(program), preexec_fn=core_files_on)
        lines = done.stdout.splitlines()
        self.assertEqual(len(lines), 4, done.stdout + done.stderr)
        self.assertNotEqual(lines[0], "a run that goes on: 0", "TRIGGER PRESENT: a call of a run that goes on may leave a core file here")
        self.assertNotEqual(lines[1], "setup itself, going on: 0", "a run that goes on keeps the limit it was started with")
        del lines[1]
        self.assertEqual(lines[1], "a run that stops: 0", "a call of a stop can leave no core file")
        self.assertEqual(lines[2], "setup itself: 0", "and the shell that waits for the call has the limit too: aws_run lowers it in setup's own shell first")

    # As BODY, with a shell function named `ulimit` in the place of the builtin: it writes the depth of the shell that called it and its arguments to a file.
    RECORDED = ('source "$1"\nAWS_CLI_PROG="$2"\nREGION=us-east-1\nPROFILE_EFF=""\n'
                'RECORD="$3"\n'
                'ulimit() { printf "%s: ulimit %s\\n" "$BASH_SUBSHELL" "$*" >> "$RECORD"; }\n'
                'aws_run one\nawsx two > /dev/null\n'
                'echo "a run that stops" >> "$RECORD"\n'
                'SETUP_STOPPING=1\naws_run one\n'
                'echo "a call outside aws_run" >> "$RECORD"\n'
                'awsx two > /dev/null\n')

    def test_r201_a_stop_lowers_the_core_limit_in_setups_own_shell_and_in_the_shell_that_starts_the_call(self) -> None:
        # The case above skips on a machine that allows no core file at all, and such a machine runs the full round. This one counts the calls of the
        # limit builtin itself, on every machine: none while the run goes on; while it stops, one in setup's own shell (aws_run, depth 0: the two shells
        # that wait for the call get the limit from it) and one in the shell that starts the AWS CLI (awsx: depth 2 under aws_run, depth 0 for a call
        # that setup makes without aws_run).
        with tempfile.TemporaryDirectory() as folder:
            record = Path(folder) / "calls-of-ulimit"
            record.write_text("", encoding="utf-8")
            done = bash_script(self.RECORDED, str(self.LIB), "/bin/echo", str(record))
            self.assertEqual((done.returncode, done.stderr), (0, ""))
            self.assertEqual(record.read_text(encoding="utf-8").splitlines(),
                             ["a run that stops", "0: ulimit -c 0", "2: ulimit -c 0", "a call outside aws_run", "0: ulimit -c 0"])


if __name__ == "__main__":
    unittest.main()
