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

Every signal is sent while setup is held at a known place (`held`, the helper of this file that waits for the pause's stand-in or for the stand-in of one
call); SignalHoldCase of test_setup_b804_lock_left.py holds the setup tests to that. The tests run `setup.sh` from a stand-in checkout against the stand-in AWS
CLI (setup_fake_aws.py). Nothing here calls AWS.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess  # nosec B404: the look at the wrapper is started with an argument list, never a shell
import sys
import unittest

from setup_waits import GroupProcess, limit
from test_setup_b804_lock_left import HUP_DEFAULT, RELEASED, SETTLING, THROTTLED, TOOLKIT, LeftBase
from test_setup_b804_wait import LOCK, MACHINE, TWO_SENTENCES, lock_lines
from test_setup_script import BASH, STUB_CARGO
from test_setup_update_guard import RUNS

# what a program started through HUP_DEFAULT prints about its own answer to a hang-up
HUP_LOOK = "import signal; print('default' if signal.getsignal(signal.SIGHUP) == signal.SIG_DFL else 'not default')"

# what setup gives the AWS CLI for every call it makes while it takes no signal (scripts/setup/lib.sh)
STOP_LIMITS = ["--cli-connect-timeout", "5", "--cli-read-timeout", "15"]
RUNNER = "hamh-setup-runner"
CHANGING = {"status": "CREATE_IN_PROGRESS", "outputs": {}, "polls_left": 10 ** 6, "then": "CREATE_COMPLETE"}
TEMPLATE_MAY_RUN = "The build that prints the CDK bootstrap template may be running in your AWS account"
TEMPLATE_LOOK = "To look at it: aws codebuild list-builds-for-project --project-name hamh-setup-runner-build --sort-order DESCENDING"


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
        self.assert_the_stop_made(calls, "get-parameter", "delete-parameter")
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
        self.assert_the_stop_made(calls, "get-parameter", "delete-parameter")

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
        self.assert_the_stop_made(calls, "get-parameter", "delete-parameter")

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
        self.assert_the_stop_made(calls, "get-parameter", "delete-parameter")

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
        self.assert_the_stop_made(calls, "get-parameter", "delete-parameter")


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
        # This case holds the status alone. What becomes of the lock after a hang-up in this moment is not the same in every run: bash 5.2.15 can end
        # on a hang-up without running its EXIT trap while it waits in a command substitution inside a command substitution, which is how aws_run
        # waits for the AWS CLI, and the lock then stays; under bash 3.2.57 and 4.2.46 the trap ran and the lock went back. The lock's way back in
        # this moment is held for Ctrl-C and a TERM signal only.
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


if __name__ == "__main__":
    unittest.main()
