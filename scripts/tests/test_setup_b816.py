"""The follow-ups of the update fix on the runner route of `./setup.sh`, each held by a case that failed before its fix.

- two setups that follow one build and end at the same moment: the one whose leave write lands last leaves the lock to the other, which has ended; the run that
  finds itself named after its own leave is the last one and removes the runner (1);
- a setup that stops following a shared build (Ctrl-C, a lost connection) takes itself out of the lock, so the setup that is still at work removes the runner (2);
- a look that fails inside the runner-removal guard keeps the runner as RETAINED and ends the run with exit 8, the way a failed removal does (3);
- the exit 7 of a lock that a manual `scripts/deploy.sh` holds says to wait for it, never to attach to it (4);
- `./setup.sh --full` on a deployed stage removes a runner that is left also when the client's folder cannot be written, because that run installs no client (5);
- a first full setup whose build failed after its deploy names `./setup.sh --update`, which builds the client of the commit the stage runs (6);
- SSM has no conditional write: an entry of the shared lock that a write of another setup at the same moment dropped is written again (8).
- issue 1134: whichever of two setups that follow one build ends first, the last one to end removes the runner, also when the other one leaves the lock to it
  between its removal guard and its release, and the warning that the runner stays is said only when it stays for a setup still at work (I1134LastSetupCase;
  the two flags of runner.sh at function level: I1134ShellCase).

They run `setup.sh` from a stand-in checkout against the stand-in AWS CLI of setup_fake_aws.py. The other setup is the stand-in's: `on_call` events write the lock as
it would (World.lock_join, lock_leave_back, lock_drop_party) and end it (runner_gone_unless_named).
"""

from __future__ import annotations

import os
import socket
import stat
import subprocess  # nosec B404: the tests start bash with argument lists, never a shell string of test data
import unittest

import setup_fake_aws as fake
from setup_waits import limit
from test_setup_update_runner import RunnerUpdateBase, fake_now

OTHER = "other-host:4242"
# issue 1134: a third setup of the same build, and a build that failed in a step before the deploy (the stage is unchanged, so the update removes its runner)
THIRD = "third-host:5151"
FAILED_BEFORE_DEPLOY = {"final": "FAILED", "result": "fail", "failed_phase": "toolchain", "detail": "SETUP-FAIL toolchain the stand-in failed here"}
FAILED_READ = "An error occurred (ThrottlingException) when calling the {op} operation: Rate exceeded"


class B816SharedLockCase(RunnerUpdateBase):
    JOIN = "codebuild batch-get-builds"

    def held(self) -> dict:
        fields = self.lock_fields()
        fields.pop("set", None)
        return fields

    def started_and_cut(self) -> dict:
        """This machine starts the build of an update and loses its connection while it follows it (exit 6): the build runs on, and the lock records it."""
        self.set_scenario(connection_lost=True)
        self.assertEqual(self.run_full(*self.UPDATE).returncode, 6)
        held = self.held()
        self.assertTrue(held.get("build"), "TRIGGER PRESENT: the lock records the build")
        return held

    def test_b816_two_setups_of_one_build_that_end_together_leave_no_runner_behind(self) -> None:
        self.deployed()
        self.commit_more()
        # a setup of the same commit on another machine joins this run's build, and ends at the same moment as this run: when this run leaves the lock to it, it has
        # already left the lock to this run (its write lands right after this run's)
        self.set_scenario(on_call=[{"match": self.JOIN, "lock_join": {"party": OTHER}},
                                   {"match": f"holder={OTHER}", "post": True, "lock_leave_back": {"party": OTHER}}])
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 0, self.out(p))
        seen = self.world().get("faults_seen", {})
        self.assertIn("event-0", seen, "TRIGGER PRESENT: the other setup joined the build")
        self.assertIn("event-1", seen, "TRIGGER PRESENT: this run left the lock to the other setup, which left it back at the same moment")
        self.assertFalse(self.runner_installed(), "the setup that finds itself last under the lock removes the runner")
        self.assertIsNone(self.lock(), "and gives the lock back")
        self.assertNotIn("RETAINED", self.out(p))

    def test_b816_a_setup_that_stops_following_a_shared_build_takes_itself_out_of_the_lock(self) -> None:
        self.deployed()
        self.commit_more()
        held = self.started_and_cut()
        # that setup runs on another machine and is still at work; this machine attaches to its build and stops following it too (Ctrl-C, a lost connection): its first
        # look at the build answers, the looks of its follow do not
        self.set_scenario(connection_lost=False)
        self.seed_lock(**{**held, "holder": OTHER, "started": fake_now(30)})
        w = self.open_world()
        w.w["faults_seen"] = {}
        w.save()
        self.set_scenario(faults=[{"match": "codebuild batch-get-builds", "after": 1, "exit": 255,
                                   "stderr": 'Could not connect to the endpoint URL: "https://codebuild.us-east-1.amazonaws.com/"'}])
        q = self.run_full(*self.UPDATE)
        self.assertEqual(q.returncode, 6, self.out(q))
        self.assertIn("Attaching to the running build", self.out(q), "TRIGGER PRESENT: this run followed the other setup's build")
        text = self.lock() or ""
        self.assertIn(OTHER, text, "the lock stays the other setup's, with its build")
        self.assertEqual(self.held().get("build"), held["build"])
        self.assertNotIn(socket.gethostname(), text, "this run took itself out, so the other setup removes the runner when it ends and nobody waits 30 minutes for it")
        self.assertIn("took itself out of the deploy lock", self.said(q))

    def test_b816_a_shared_lock_entry_that_a_write_at_the_same_moment_dropped_is_written_again(self) -> None:
        self.deployed()
        self.commit_more()
        held = self.started_and_cut()
        self.set_scenario(connection_lost=False)
        self.seed_lock(**{**held, "holder": OTHER, "started": fake_now(30)})
        # the other setup renews the lock in the same second as this run writes itself into it, from a read made before (SSM has no conditional write): this run's
        # entry is gone. That setup sees the build end first and ends while this run reads the build's result: it removes the runner when the lock names no setup of
        # this machine.
        self.set_scenario(on_call=[{"match": f"parties={OTHER}@", "post": True, "lock_drop_party": {"party": OTHER}},
                                   {"match": "/result.json", "armed_by": f"parties={OTHER}@",
                                    "runner_gone_unless_named": {"host": socket.gethostname()}}])
        q = self.run_full(*self.UPDATE)
        seen = self.world().get("faults_seen", {})
        self.assertIn("event-0", seen, "TRIGGER PRESENT: the other setup's write dropped this run's entry")
        self.assertIn("event-1", seen, "TRIGGER PRESENT: the other setup ended while this run read the result of the build")
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertTrue(self.installed().is_file(), "the runner and its bucket were still there for this run's client")


class B816RemovalCase(RunnerUpdateBase):
    def lock_reads(self, since: int) -> int:
        # issue 1329, part c: the read-back after each write of the lock (its query names the version, the time and the value) is no read of setup's own
        # decisions, and the stand-in's faults do not count it unless they say so (setup_fake_aws.Cli.is_readback)
        return sum(1 for c in self.normalized_calls()[since:] if c[:2] == ["ssm", "get-parameter"] and fake.LOCK_PARAM in c
                   and fake.Cli.READBACK_QUERY not in c)

    def clear_faults(self) -> None:
        w = self.open_world()
        w.w["faults_seen"] = {}
        w.save()

    def test_b816_a_look_that_fails_in_the_runner_removal_guard_keeps_the_runner_retained_with_exit_8(self) -> None:
        self.deployed()
        # the position of the guard's read of the lock: the second to last read of an update (the release reads it last)
        self.commit_more("COUNT.md")
        n = len(self.normalized_calls())
        self.assertEqual(self.run_full(*self.UPDATE).returncode, 0)
        reads = self.lock_reads(n)
        cases = [("list-builds", {"match": "codebuild list-builds-for-project", "stderr": FAILED_READ.format(op="ListBuildsForProject")}),
                 ("batch-get-builds", {"match": "IN_PROGRESS'].id", "stderr": FAILED_READ.format(op="BatchGetBuilds")}),
                 ("lock", {"match": f"ssm get-parameter --name {fake.LOCK_PARAM}", "after": reads - 2, "times": 1, "stderr": FAILED_READ.format(op="GetParameter")})]
        for k, (what, fault) in enumerate(cases):
            with self.subTest(what=what):
                self.commit_more(f"C{k}.md")
                self.clear_faults()
                self.set_scenario(faults=[dict(fault, exit=254)])
                p = self.run_full(*self.UPDATE)
                self.set_scenario(faults=[])
                self.assertTrue(self.world().get("faults_seen", {}).get("0"), "TRIGGER PRESENT: the guard's look failed")
                self.assertEqual(p.returncode, 8, self.out(p))
                self.assertIn("RETAINED stack hamh-setup-runner", self.out(p))
                self.assertIn("Rate exceeded", self.said(p))
                self.assertTrue(self.runner_installed(), "the runner is never removed on a guess")

    def test_b816_full_on_a_deployed_stage_removes_a_left_runner_when_the_client_folder_cannot_be_written(self) -> None:
        self.deployed()
        w = self.open_world()
        w.make_runner()
        w.save()
        bindir = self.installed().parent
        mode = stat.S_IMODE(bindir.stat().st_mode)
        os.chmod(bindir, 0o500)  # the owner may read and enter it, nobody may write
        self.addCleanup(os.chmod, bindir, mode)
        before = self.installed().read_bytes()
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertIn("already deployed", self.out(p), "TRIGGER PRESENT: the stage is deployed, so this run builds and installs nothing")
        self.assertNotIn("you cannot write to the folder", self.said(p))
        self.assertFalse(self.runner_installed(), "the runner that was left is removed")
        self.assertEqual(self.installed().read_bytes(), before, "the client is as it was")
        # the way that already worked stays: --prefix names a folder you can write to
        w = self.open_world()
        w.make_runner()
        w.save()
        q = self.run_full(*self.ARGS, "--prefix", str(self.tmp / "other-prefix"))
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertFalse(self.runner_installed())


class I1134LastSetupCase(RunnerUpdateBase):
    """Issue 1134: two setups that follow one build and end within seconds of each other leave no runner behind. Whichever of the two ends first, the last one
    removes the runner and deletes the lock, and the warning that the runner stays is said only when this run leaves the lock to a setup still at work under it.
    The other setup is the stand-in's (World.lock_join, lock_leave_back, runner_gone_unless_named), as in B816SharedLockCase above."""

    JOIN = "codebuild batch-get-builds"
    WARNING = "is not removed"
    AT_WORK = f"another setup follows the same build and still uses the runner ({OTHER})"

    def run_log(self) -> str:
        """The log of this machine's newest run."""
        logs = sorted((self.receipt_path().parent / "logs").glob("setup-*.log"))
        return logs[-1].read_text(encoding="utf-8") if logs else ""

    def finish(self, p):
        self.assertEqual(p.returncode, 0, self.out(p))
        self.assertNotIn("RETAINED", self.out(p))
        return self.world().get("faults_seen", {})

    def test_i1134_the_other_setup_ends_first_and_leaves_the_lock_after_this_runs_guard_saw_it_this_run_removes_the_runner(self) -> None:
        self.deployed()
        self.commit_more()
        # Another setup joins this run's build. After this run's client is downloaded it renews the lock twice (after the download, and before the removal: a write and
        # the read that checks it); its removal guard then reads the lock and finds the other setup at work. Right after that read the other setup ends: it leaves
        # the lock to this run, so the release that follows finds this run alone under the lock.
        self.set_scenario(on_call=[{"match": self.JOIN, "lock_join": {"party": OTHER}},
                                   {"match": "ssm put-parameter", "armed_by": "/SHA256SUMS"},
                                   {"match": "ssm put-parameter", "after_event": 1},
                                   {"match": "ssm get-parameter", "after_event": 2},
                                   {"match": "ssm get-parameter", "after_event": 3, "post": True, "lock_leave_back": {"party": OTHER}}])
        p = self.run_full(*self.UPDATE)
        seen = self.finish(p)
        self.assertIn("event-0", seen, "TRIGGER PRESENT: the other setup joined the build")
        self.assertIn("event-4", seen, "TRIGGER PRESENT: the other setup left the lock to this run after this run's guard had read it")
        self.assertIn(self.AT_WORK, self.run_log(), "TRIGGER PRESENT: this run's guard found the other setup at work")
        self.assertFalse(self.runner_installed(), "the last setup to end removes the runner")
        self.assertIsNone(self.lock(), "and deletes the lock")
        self.assertNotIn(self.WARNING, self.said(p), "no warning sends the user to a setup that has ended")

    def test_i1134_both_end_together_and_the_other_setup_leaves_the_lock_back_this_run_removes_the_runner_with_no_warning(self) -> None:
        self.deployed()
        self.commit_more()
        # this run leaves the lock to the other setup, which ends at the same moment and leaves it back: its write lands right after this run's
        self.set_scenario(on_call=[{"match": self.JOIN, "lock_join": {"party": OTHER}},
                                   {"match": f"holder={OTHER}", "post": True, "lock_leave_back": {"party": OTHER}}])
        p = self.run_full(*self.UPDATE)
        seen = self.finish(p)
        self.assertIn("event-1", seen, "TRIGGER PRESENT: this run left the lock to the other setup, which left it back at the same moment")
        self.assertFalse(self.runner_installed())
        self.assertIsNone(self.lock())
        self.assertNotIn(self.WARNING, self.said(p), "the runner is removed, so no line says it stays")

    def test_i1134_this_run_ends_first_and_the_other_setup_that_ends_a_moment_later_removes_the_runner(self) -> None:
        self.deployed()
        self.commit_more()
        # this run leaves the lock to the other setup, which reads it after that write, finds itself alone and removes the runner and the lock: it ends before this
        # run reads the lock again
        self.set_scenario(on_call=[{"match": self.JOIN, "lock_join": {"party": OTHER}},
                                   {"match": "ssm get-parameter", "armed_by": f"holder={OTHER}", "runner_gone_unless_named": {"host": socket.gethostname()}}])
        p = self.run_full(*self.UPDATE)
        seen = self.finish(p)
        self.assertIn("event-1", seen, "TRIGGER PRESENT: the other setup ended after this run had left the lock to it")
        self.assertFalse(self.runner_installed())
        self.assertIsNone(self.lock())
        said = self.said(p)
        self.assertEqual(said.count(self.WARNING), 1, said)
        self.assertIn(OTHER, said, "the one warning names the setup this run left the runner to")

    def test_i1134_a_setup_that_ends_while_the_other_still_runs_leaves_the_runner_and_the_lock_to_it(self) -> None:
        self.deployed()
        self.commit_more()
        self.set_scenario(on_call=[{"match": self.JOIN, "lock_join": {"party": OTHER}}])
        p = self.run_full(*self.UPDATE)
        seen = self.finish(p)
        self.assertIn("event-0", seen, "TRIGGER PRESENT: the other setup joined the build")
        self.assertTrue(self.runner_installed(), "the runner stays for the setup that still downloads its client")
        self.assertEqual(self.lock_fields().get("holder"), OTHER, "the lock is left to it, so it is the last one and removes the runner when it ends")
        self.assertNotIn(socket.gethostname(), self.lock() or "")
        said = self.said(p)
        self.assertEqual(said.count(self.WARNING), 1, said)
        self.assertIn(self.AT_WORK, said)


    def test_i1134_a_third_setup_that_joins_before_the_last_ones_removal_keeps_the_runner_with_one_warning(self) -> None:
        self.deployed()
        self.commit_more()
        # as in the first case, the other setup leaves the lock to this run right after this run's guard read, so the release finds this run alone; then a third
        # setup of the same build writes itself into the lock right before the guard of this run's removal reads it
        self.set_scenario(on_call=[{"match": self.JOIN, "lock_join": {"party": OTHER}},
                                   {"match": "ssm put-parameter", "armed_by": "/SHA256SUMS"},
                                   {"match": "ssm put-parameter", "after_event": 1},
                                   {"match": "ssm get-parameter", "after_event": 2},
                                   {"match": "ssm get-parameter", "after_event": 3, "post": True, "lock_leave_back": {"party": OTHER}},
                                   {"match": "ssm get-parameter", "after_event": 4},
                                   {"match": "ssm get-parameter", "after_event": 5, "lock_join": {"party": THIRD}}])
        p = self.run_full(*self.UPDATE)
        seen = self.finish(p)
        self.assertIn("event-6", seen, "TRIGGER PRESENT: a third setup joined after this run found itself alone")
        self.assertTrue(self.runner_installed(), "the runner stays for the third setup")
        self.assertEqual(self.lock_fields().get("holder"), THIRD)
        self.assertNotIn(socket.gethostname(), self.lock() or "")
        said = self.said(p)
        self.assertEqual(said.count(self.WARNING), 1, said)
        self.assertIn(THIRD, said)

    def test_i1134_a_third_setup_that_joins_after_the_lock_was_left_back_keeps_the_runner_with_one_warning(self) -> None:
        self.deployed()
        self.commit_more()
        # this run leaves the lock to the other setup, which leaves it back; this run's second look finds itself named, and a third setup of the same build writes
        # itself into the lock right before the guard of this run's removal reads it
        self.set_scenario(on_call=[{"match": self.JOIN, "lock_join": {"party": OTHER}},
                                   {"match": f"holder={OTHER}", "post": True, "lock_leave_back": {"party": OTHER}},
                                   {"match": "ssm get-parameter", "after_event": 1},
                                   {"match": "ssm get-parameter", "after_event": 2, "lock_join": {"party": THIRD}}])
        p = self.run_full(*self.UPDATE)
        seen = self.finish(p)
        self.assertIn("event-3", seen, "TRIGGER PRESENT: a third setup joined after the lock was left back to this run")
        self.assertTrue(self.runner_installed(), "the runner stays for the third setup")
        self.assertEqual(self.lock_fields().get("holder"), THIRD)
        said = self.said(p)
        self.assertEqual(said.count(self.WARNING), 1, said)
        self.assertIn(THIRD, said)

    def test_i1134_two_setups_of_a_build_that_failed_before_the_deploy_leave_no_runner_in_either_order(self) -> None:
        self.deployed()
        orders = [
            # the other setup leaves the lock to this run right after this run's guard read it
            ("the other ends first", [{"match": "ssm get-parameter", "armed_by": "/result.json", "post": True, "lock_leave_back": {"party": OTHER}}]),
            # this run leaves the lock to the other setup, which leaves it back right after
            ("this run ends first", [{"match": f"holder={OTHER}", "post": True, "lock_leave_back": {"party": OTHER}}]),
        ]
        for k, (order, events) in enumerate(orders):
            with self.subTest(order=order):
                self.commit_more(f"F{k}.md")
                w = self.open_world()
                w.w["faults_seen"] = {}
                w.save()
                self.set_scenario(build=FAILED_BEFORE_DEPLOY, on_call=[{"match": self.JOIN, "lock_join": {"party": OTHER}}, *events])
                p = self.run_full(*self.UPDATE)
                self.assertEqual(p.returncode, 5, self.out(p))
                seen = self.world().get("faults_seen", {})
                self.assertIn("event-1", seen, "TRIGGER PRESENT: the other setup left the lock to this run")
                self.assertIn("The stage is unchanged", self.said(p), "TRIGGER PRESENT: the build failed before the deploy")
                self.assertFalse(self.runner_installed(), "the last setup to end removes the runner")
                self.assertIsNone(self.lock())
                self.assertNotIn(self.WARNING, self.said(p))
                self.assertIn("The runner is removed.", self.said(p))

    # The east setup of issue 1134: this run ATTACHES to the running build of the other setup and follows it to the end. Its removal guard
    # reads the lock with the other setup at work; right after that read the other setup leaves the lock to this run (the same chain of
    # events as the first test of this case, without the join: this run is the one that joined).
    CHAIN_AFTER_GUARD = [{"match": "ssm put-parameter", "armed_by": "/SHA256SUMS"},
                         {"match": "ssm put-parameter", "after_event": 1},
                         {"match": "ssm get-parameter", "after_event": 2},
                         {"match": "ssm get-parameter", "after_event": 3, "post": True, "lock_leave_back": {"party": OTHER}}]

    def attach_to_other(self) -> None:
        """This machine's update loses its connection while it follows the build (exit 6), the lock then names the other setup as the
        holder of that build, and the next run of this machine attaches to it (B816SharedLockCase.started_and_cut, then the lock)."""
        self.deployed()
        self.commit_more()
        self.set_scenario(connection_lost=True)
        self.assertEqual(self.run_full(*self.UPDATE).returncode, 6)
        held = self.lock_fields()
        held.pop("set", None)
        self.assertTrue(held.get("build"), "TRIGGER PRESENT: the lock records the build")
        self.set_scenario(connection_lost=False)
        self.seed_lock(**{**held, "holder": OTHER, "started": fake_now(0)})
        w = self.open_world()
        w.w["faults_seen"] = {}
        w.save()

    def test_i1134_a_run_attached_to_the_other_setups_build_removes_the_runner_when_the_other_leaves_the_lock_after_its_guard(self) -> None:
        self.attach_to_other()
        # event-0 matches no call, so that the indexes of the chain are those of the first test of this case (1 to 4)
        self.set_scenario(on_call=[{"match": "no call holds these words"}, *self.CHAIN_AFTER_GUARD])
        p = self.run_full(*self.UPDATE)
        out = self.said(p)
        seen = self.finish(p)
        self.assertIn("Attaching to the running build", out, "TRIGGER PRESENT: this run attached to the other setup's build")
        self.assertIn("event-4", seen, "TRIGGER PRESENT: the other setup left the lock to this run after this run's guard had read it")
        self.assertIn(self.AT_WORK, self.run_log(), "TRIGGER PRESENT: this run's guard found the other setup at work")
        self.assertFalse(self.runner_installed(), "the last setup to end removes the runner")
        self.assertIsNone(self.lock(), "and deletes the lock")
        self.assertNotIn(self.WARNING, out, "no warning sends the user to a setup that has ended")


class I1134ShellCase(unittest.TestCase):
    """Issue 1134, the two flags of runner.sh at function level, with the AWS calls stood in by shell functions: a guard that blocks for a running build after one that
    blocked for a setup at work is no shared block, and a value of RN_RELEASE_LAST from the caller's environment does not keep a lock that a release should delete.
    The script goes to bash on standard input."""

    PREFIX = ("set -u\n. scripts/setup/names.sh\n. scripts/setup/lib.sh\n. scripts/setup/runner.sh\n"
              "aws_run() {\n"
              "  case \"$1 $2\" in\n"
              "    'ssm get-parameter') AWS_OUT=$LOCK_TEXT; return 0 ;;\n"
              "    'ssm delete-parameter') echo 'CALL delete-parameter'; return 0 ;;\n"
              "    'codebuild list-builds-for-project'|'codebuild batch-get-builds') AWS_OUT=hamh-setup-runner-build:b1; return 0 ;;\n"
              "  esac\n"
              "  echo \"CALL unexpected $1 $2\"; return 1\n"
              "}\n"
              "STAGE=direct RN_PROJECT=hamh-setup-runner-build RN_LOCK_HELD=1 RN_LOCK_TOKEN=tok RN_EXISTS=1\n"
              "me=\"$(uname -n):$$\" now=$(setup_now)\n"
              "ALONE=\"token=tok\nholder=$me\nstarted=$now\"\n"
              "SHARED=\"$ALONE\nparties=other-host:4242@$now,$me@$now\"\n")

    def run_script(self, body: str, **env: str) -> str:
        p = subprocess.run(["bash", "-s"], input=self.PREFIX + body, capture_output=True, text=True, cwd=str(fake.REPO), env={**os.environ, **env},  # nosec B603: argument list, a fixed script of this file on standard input; B607: bash on PATH as the setup tests use it
                           timeout=limit(60))
        self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
        return " ".join((p.stdout + p.stderr).split())

    def test_i1134_a_guard_that_blocks_for_a_running_build_after_a_shared_block_warns_at_once(self) -> None:
        out = self.run_script("LOCK_TEXT=$SHARED\nrn_remove_blocked\necho \"FIRST $? shared=$RN_BLOCKED_SHARED\"\n"
                              "LOCK_TEXT=$ALONE\nrn_remove shared\necho \"SECOND $?\"\n")
        self.assertIn("FIRST 0 shared=1", out, "TRIGGER PRESENT: the first look found another setup at work")
        self.assertIn("SECOND 2", out, "a running build of the runner is said at once: no setup under the lock decides it later")
        self.assertIn("is not removed: the build hamh-setup-runner-build:b1 of the runner is running", out)

    def test_i1134_a_value_of_the_flag_in_the_environment_keeps_no_lock(self) -> None:
        out = self.run_script("LOCK_TEXT=$ALONE\nrn_lease_release\necho \"RELEASE $RN_RELEASE held=$RN_LOCK_HELD\"\n", RN_RELEASE_LAST="1")
        self.assertIn("CALL delete-parameter", out)
        self.assertIn("RELEASE released held=0", out, "a release of a run alone under its lock deletes it unless this run asked for the last-one look")


class B816MessageCase(RunnerUpdateBase):
    def test_b816_a_lock_that_a_manual_deploy_holds_says_to_wait_for_it_and_not_to_attach(self) -> None:
        first = self.deployed()
        self.commit_more()
        before = len(self.mutations())
        self.seed_lock(token="56" * 16, holder="build-box:4321", identity=f"arn:aws:iam::{self.ACCOUNT}:user/setup-test", route="manual", started=fake_now(60),
                       commit=first, inputs="", build="")
        p = self.run_full(*self.UPDATE)
        self.assertEqual(p.returncode, 7, self.out(p))
        flat = self.flat(p)
        self.assertIn("route manual", flat, "TRIGGER PRESENT: the holder is a manual deploy")
        self.assertNotIn("git checkout", flat)
        self.assertNotIn("to attach to it", flat)
        self.assertIn("scripts/deploy.sh", flat)
        self.assertIn("Wait for it to end", flat)
        self.assertEqual(len(self.mutations()), before, "nothing is created")

    def test_b816_a_first_setup_whose_build_failed_after_the_deploy_names_the_update(self) -> None:
        self.set_scenario(build={"final": "FAILED", "result": "fail", "failed_phase": "client", "detail": "SETUP-FAIL client the stand-in failed here"})
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 5, self.out(p))
        said = self.said(p)
        self.assertIn("only the step client failed", said, "TRIGGER PRESENT: the build failed after its deploy")
        self.assertIn("You run ./setup.sh --update to finish", said)
        self.assertNotIn("You run ./setup.sh --full to finish", said)


if __name__ == "__main__":
    unittest.main()
