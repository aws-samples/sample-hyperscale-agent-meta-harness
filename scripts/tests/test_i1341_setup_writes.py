"""Issue 1341: the writes check of the setup test against the real client counts only what its own setup run writes.

`WritesCase` of test_setup_against_the_real_ham.py watches the real HOME's settings, client and AWS folders, the checkout and the top of /tmp
while setup.sh runs. In a parallel run of the scripts suite every test process shares those places, so a write by another process turned the
case red. The watch is `setup_writes.watched_run`, which takes its places as arguments; these tests give it stand-ins under the session
TMPDIR, so no test here writes to the real /tmp, the real HOME or the checkout:

  a writer process (`setup_writes.py writer`) beside the setup run makes files at the top of the stand-in /tmp and adds lines to a file of the
  stand-in `.aws` place and of the stand-in checkout until the run ends: the base's comparison reports it, the new check does not;
  the stand-in AWS CLI on the setup's PATH, which setup asks for `--version`, writes a file of its own name where I1341_SETUP_WRITES_TO says:
  the new check fails and names the place, at the top of the stand-in /tmp, in the stand-in `.aws` and in the stand-in checkout.

Each setup run uses the stand-in `ham` of `SetupBase.make_artifact`, so no case needs cargo. Every case fails first without TMPDIR. The openat2 case
is skipped, with a reason that names ENOSYS and the host, where openat2 itself answers ENOSYS (`setup_writes.openat2_missing`, a probe on a file of
its own under TMPDIR); there no setup process can make the call. Run with:
  $HAMH_PYTHON -m unittest discover -s scripts/tests -p test_i1341_setup_writes.py
"""

from __future__ import annotations

import contextlib
import errno
import io
import os
import platform
import socket
import struct
import subprocess  # nosec B404: the tests start setup.sh and the writer with argument lists, never a shell
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import setup_writes
from setup_waits import limit, wait_for
from setup_writes import IOCTL_RECV, IOCTL_SEND, Places, Supervisor, base_changes, base_snapshot, watched_run
from test_setup_script import BASH, RUN_BASE, SCRIPT, SetupBase

HERE = Path(__file__).resolve().parent
WRITER = HERE / "setup_writes.py"
# Stand-ins of places of the real HOME and of the folders a checkout skips.
HOME_PLACES = (".aws", ".config/ham", ".local/bin")
SKIP = frozenset({".git", "target"})
# An IAM Identity Center profile: setup asks the AWS CLI for its version and reads no credential.
SSO_PROFILE = "[profile sso1]\nregion = us-east-1\nsso_session = corp\nsso_role_name = Developer\n\n[sso-session corp]\nsso_region = us-east-1\n"
# The stand-in AWS CLI: answers `--version` and refuses the rest, as STUB_AWS does; when I1341_SETUP_WRITES_TO names a file it writes that file
# first, which is a write of the setup run itself.
STUB_AWS_THAT_WRITES = r'''#!/bin/sh
printf '%s\n' "$*" >> "${STUB_LOG:?}/aws.log"
if [ -n "${I1341_SETUP_WRITES_TO:-}" ]; then
  printf 'written by the setup run\n' > "$I1341_SETUP_WRITES_TO"
fi
if [ "$1" = "--version" ]; then
  echo "aws-cli/2.37.2 Python/3.13.9 Linux/6.1.0 exe/x86_64"
  exit 0
fi
echo "stub aws: setup.sh must not run: $*" >&2
exit 64
'''


class TmpdirGuard(unittest.TestCase):
    """A case that makes its folders only under the session's TMPDIR: without TMPDIR it fails before it makes anything."""

    def setUp(self) -> None:
        if not os.environ.get("TMPDIR"):
            self.fail("TMPDIR is not set: these cases make their folders only under the session's TMPDIR")
        super().setUp()


class I1341Base(SetupBase):
    def setUp(self) -> None:
        if not os.environ.get("TMPDIR"):
            # without it SetupBase and the stand-ins below would be made in the system temp folder, which no case of this file may write to
            self.fail("TMPDIR is not set: these cases make their setup folder and stand-ins only under the session's TMPDIR")
        super().setUp()
        # beside the setup's own folder: in the session TMPDIR, where SetupBase makes that folder
        td = tempfile.TemporaryDirectory(prefix="i1341-places-", dir=str(self.tmp.parent))
        self.addCleanup(td.cleanup)
        self.shared = Path(td.name).resolve()
        real_home = self.shared / "real-home"
        for rel in HOME_PLACES:
            (real_home / rel).mkdir(parents=True)
        self.aws_file = real_home / ".aws" / "config"
        self.aws_file.write_text("[default]\nregion = us-east-1\n", encoding="utf-8")
        system_tmp = self.shared / "system-tmp"
        system_tmp.mkdir()
        checkout = self.shared / "checkout"
        (checkout / "scripts").mkdir(parents=True)
        (checkout / "target").mkdir()
        (checkout / "README.md").write_text("a stand-in checkout\n", encoding="utf-8")
        (checkout / "scripts" / "tool.sh").write_text("echo a tool\n", encoding="utf-8")
        (checkout / "target" / "out.txt").write_text("build output\n", encoding="utf-8")
        self.checkout_file = checkout / "README.md"
        self.places = Places(real_home, HOME_PLACES, checkout, SKIP, system_tmp)
        (self.home / ".aws" / "config").write_text(SSO_PROFILE, encoding="utf-8")
        self.write_stub("aws", STUB_AWS_THAT_WRITES)
        self.artifact = self.make_artifact()
        self.writer = None

    # ---- the setup run -------------------------------------------------------------------------
    def argv(self) -> list:
        return [BASH, str(SCRIPT), "--client-only", "--from", str(self.artifact), "--profile", "sso1", "--region", "us-east-1", "--yes"]

    def run_watched(self, **kw):
        extra = {"I1341_SETUP_WRITES_TO": str(kw.pop("writes_to"))} if "writes_to" in kw else {}
        outcome = watched_run(self.argv(), env=self.env(**extra), cwd=str(self.tmp), stdin=subprocess.DEVNULL, timeout=limit(RUN_BASE),
                              places=self.places, tmpdir=self.tmp, before_verdict=self.stop_writer, **kw)
        self.assertEqual(outcome.proc.returncode, 0, self.out(outcome.proc))
        self.assertEqual(self.log_lines("aws.log"), ["--version"], "setup asked the stand-in AWS CLI for its version and nothing else")
        return outcome

    # ---- the writer beside it ------------------------------------------------------------------
    def start_writer(self, *targets: str) -> None:
        d = self.shared / "writer"
        d.mkdir()
        self.ready, self.stop = d / "ready.txt", d / "stop.txt"
        self.writer = subprocess.Popen([sys.executable, "-B", str(WRITER), "writer", str(self.ready), str(self.stop), *targets],  # nosec B603: argument list, no shell, the writer of this checkout  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
                                       stdin=subprocess.DEVNULL, cwd=str(self.shared))
        self.addCleanup(self.kill_writer)
        wait_for(lambda: self.ready.is_file() or self.writer.poll() is not None, 30.0, "the writer's first round")
        self.assertIsNone(self.writer.poll(), "the writer ended before the setup run")

    def stop_writer(self) -> None:
        if self.writer is None or self.writer.poll() is not None:
            return
        self.stop.write_text("stop\n", encoding="utf-8")
        self.assertEqual(self.writer.wait(timeout=limit(60)), 0, "the writer ends after one more round")

    def kill_writer(self) -> None:
        if self.writer is not None and self.writer.poll() is None:
            self.writer.kill()
            self.writer.wait(timeout=limit(30))

    def all_targets(self) -> tuple:
        return ("top", str(self.places.system_tmp), "append", str(self.aws_file), "append", str(self.checkout_file))

    def is_fallback(self, outcome) -> bool:
        """On a host that refuses the listener the watch is the base's comparison: it names the reason, and another process's writes are
        still reported (the limit of the fallback, never a pass on less). True when the case has checked that."""
        if outcome.mode != "fallback":
            self.assertEqual(outcome.mode, "listener")
            return False
        self.assertTrue(outcome.reason)
        self.assertNotEqual(outcome.problems, [], "the base's comparison reports the writer beside the run")
        return True

    def is_fallback_of_a_call(self, outcome, changed: bool) -> bool:
        """The fallback of one call: the base's comparison names the checkout only when the call changed a file there. True when checked."""
        if outcome.mode != "fallback":
            self.assertEqual(outcome.mode, "listener")
            return False
        self.assertTrue(outcome.reason)
        self.assertEqual(any("checkout" in line for line in outcome.problems), changed, outcome.problems)
        return True

    def assert_the_writer_wrote_during_the_run(self) -> None:
        self.assertGreaterEqual(len(list(self.places.system_tmp.glob("other-process-*.txt"))), 2, "the writer made files before and after the run started")


class ControlCase(I1341Base):
    def test_i1341_the_base_comparison_reports_a_writer_beside_the_setup_run(self) -> None:
        self.start_writer(*self.all_targets())
        before = base_snapshot(self.places)
        p = self.run_setup(*self.argv()[2:])
        self.stop_writer()
        self.assertEqual(p.returncode, 0, self.out(p))
        problems = base_changes(self.places, before, self.tmp)
        self.assertTrue(any(str(self.places.system_tmp) in line for line in problems), problems)
        self.assertTrue(any(str(self.places.home / ".aws") in line for line in problems), problems)
        self.assertTrue(any("checkout" in line for line in problems), problems)


class OtherWriterCase(I1341Base):
    def test_i1341_the_new_check_passes_with_a_writer_beside_the_setup_run(self) -> None:
        self.start_writer(*self.all_targets())
        outcome = self.run_watched()
        self.assert_the_writer_wrote_during_the_run()
        if self.is_fallback(outcome):
            return
        self.assertEqual(outcome.problems, [], "another process's writes are not the setup's")

    def test_i1341_a_writer_that_changes_a_checkout_file_does_not_turn_the_new_check_red(self) -> None:
        self.start_writer("append", str(self.checkout_file))
        outcome = self.run_watched()
        if self.is_fallback(outcome):
            return
        self.assertGreater(self.checkout_file.stat().st_size, len("a stand-in checkout\n"), "the writer changed the checkout file")
        self.assertEqual(outcome.problems, [], "another process's change of a checkout file is not the setup's")


class SetupWriteCase(I1341Base):
    def assert_named(self, outcome, place: Path, written: Path) -> None:
        self.assertTrue(written.is_file(), "the stand-in AWS CLI wrote its file")
        self.assertTrue(any(str(place) in line for line in outcome.problems), outcome.problems)

    def test_i1341_the_new_check_fails_when_the_setup_writes_at_the_top_of_the_system_tmp(self) -> None:
        written = self.places.system_tmp / "aws-cli-version.txt"
        self.assert_named(self.run_watched(writes_to=written), self.places.system_tmp, written)

    def test_i1341_the_new_check_fails_when_the_setup_writes_to_a_home_place(self) -> None:
        written = self.places.home / ".aws" / "version-cache.txt"
        self.assert_named(self.run_watched(writes_to=written), self.places.home / ".aws", written)

    def test_i1341_the_new_check_fails_when_the_setup_writes_to_the_checkout(self) -> None:
        written = self.places.checkout / "scripts" / "notes.txt"
        self.assert_named(self.run_watched(writes_to=written), self.places.checkout, written)

    def test_i1341_the_new_check_fails_on_a_setup_write_while_another_process_writes(self) -> None:
        self.start_writer(*self.all_targets())
        written = self.places.system_tmp / "aws-cli-version.txt"
        outcome = self.run_watched(writes_to=written)
        self.assert_named(outcome, self.places.system_tmp, written)
        self.assertTrue(any("aws-cli-version.txt" in line for line in outcome.problems), outcome.problems)


class CallsCase(I1341Base):
    def watch(self, folder: Path):
        folder.mkdir()
        return watched_run([sys.executable, "-B", str(WRITER), "calls", str(folder)], env=self.env(), cwd=str(self.tmp), stdin=subprocess.DEVNULL,
                           timeout=limit(60), places=self.places, tmpdir=self.tmp)

    def test_i1341_each_kind_of_call_in_a_place_is_named_and_a_read_is_not(self) -> None:
        outcome = self.watch(self.places.checkout / "scripts" / "calls")
        self.assertEqual(outcome.proc.returncode, 0, outcome.proc.stderr)
        if outcome.mode == "fallback":
            # the base's comparison names the folder the calls left changed, not each call
            self.assertTrue(outcome.reason and any("checkout" in line for line in outcome.problems), outcome.problems)
            return
        self.assertEqual(outcome.mode, "listener")
        named = "\n".join(outcome.problems)
        # the calls as the C library of each machine makes them: aarch64 has no mkdir or rmdir (mkdirat, and unlinkat with AT_REMOVEDIR)
        for call, name in (("mkdir(at)?", "made"), ("open(at)?", "first.txt"), ("rename(at2?)?", "second.txt"), ("link(at)?", "linked.txt"),
                           ("symlink(at)?", "pointer.txt"), ("(chmod|fchmodat2?)", "second.txt"), ("(utimensat|utimes?)", "second.txt"),
                           ("unlink(at)?", "linked.txt"), ("(rmdir|unlinkat)", "made")):
            with self.subTest(call=call):
                self.assertRegex(named, rf"(?m): {call} \S*/calls/{name}$", named)
        self.assertEqual([line for line in outcome.problems if line.endswith("/pointer.txt") and ": open" in line], [], "a read is no write")

    def test_i1341_an_openat2_read_is_no_write_and_an_openat2_create_is_named(self) -> None:
        missing = setup_writes.openat2_missing(self.tmp)
        if missing:
            self.skipTest(missing)
        target = self.places.checkout / "README.md"
        for mode, want in (("read", []), ("create", [f"setup wrote to the checkout {self.places.checkout}: openat2 {target}"])):
            with self.subTest(mode=mode):
                outcome = watched_run([sys.executable, "-B", str(WRITER), "openat2", str(target), mode], env=self.env(), cwd=str(self.tmp),
                                      stdin=subprocess.DEVNULL, timeout=limit(60), places=self.places, tmpdir=self.tmp)
                self.assertEqual(outcome.proc.returncode, 0, outcome.proc.stderr)
                if self.is_fallback_of_a_call(outcome, mode == "create"):
                    continue
                self.assertEqual(outcome.problems, want)

    def test_d1341fix_a_unix_socket_bound_to_a_path_in_a_place_is_named_and_other_binds_are_not(self) -> None:
        # bind(AF_UNIX) of a path makes an entry in its folder; an abstract Unix socket and a TCP port make none
        for folder, place in ((self.places.checkout / "scripts" / "sockets", f"setup wrote to the checkout {self.places.checkout}"),
                              (self.places.system_tmp, f"setup wrote at the top of {self.places.system_tmp}")):
            with self.subTest(folder=folder.name):
                folder.mkdir(exist_ok=True)
                outcome = watched_run([sys.executable, "-B", str(WRITER), "binds", str(folder)], env=self.env(), cwd=str(self.tmp),
                                      stdin=subprocess.DEVNULL, timeout=limit(60), places=self.places, tmpdir=self.tmp)
                self.assertEqual(outcome.proc.returncode, 0, outcome.proc.stderr)
                if self.is_fallback_of_a_call(outcome, folder != self.places.system_tmp):
                    continue
                self.assertEqual(outcome.problems, [f"{place}: bind {folder / 'listen.sock'}"])

    def test_i1341_a_tmpdir_inside_a_watched_place_is_the_setup_s_own(self) -> None:
        # on a host whose session TMPDIR lies in the checkout or a HOME place, the setup's TMPDIR sits inside a watched place
        own = self.places.checkout / "scripts" / "own-tmpdir"
        (own / "calls").mkdir(parents=True)
        outcome = watched_run([sys.executable, "-B", str(WRITER), "calls", str(own / "calls")], env=self.env(), cwd=str(self.tmp),
                              stdin=subprocess.DEVNULL, timeout=limit(60), places=self.places, tmpdir=own)
        self.assertEqual(outcome.proc.returncode, 0, outcome.proc.stderr)
        if outcome.mode == "fallback":
            self.assertTrue(outcome.reason)
            return
        self.assertEqual(outcome.mode, "listener")
        self.assertEqual(outcome.problems, [], "the calls are inside the setup's own TMPDIR")

    def test_i1341_a_call_the_supervisor_cannot_read_is_a_problem_while_it_waits(self) -> None:
        supervisor = Supervisor(-1, {56: "openat", 257: "openat"}, self.places, self.tmp)
        sent = []

        def ioctl(fd, request, arg, *rest):
            if request == IOCTL_RECV:
                struct.pack_into("=QIIiIQ", arg, 0, 7, 2 ** 22, 0, 56, 0, 0)  # call 7 of a process that does not exist
                struct.pack_into("=6Q", arg, 32, 0, 4096, 0, 0, 0, 0)
            elif request == IOCTL_SEND:
                sent.append(struct.unpack("=QqiI", arg))
            return 0

        for still_waiting, want in ((True, 1), (False, 0)):
            with self.subTest(still_waiting=still_waiting):
                supervisor.errors.clear()
                sent.clear()
                supervisor._still_waiting = lambda nid, w=still_waiting: w
                with mock.patch("setup_writes.fcntl.ioctl", ioctl):
                    supervisor._one()
                self.assertEqual(len(supervisor.problems()), want, supervisor.problems())
                self.assertEqual([s[0] for s in sent], [7], "the call is answered either way")

    def test_i1341_calls_inside_tmpdir_and_in_skipped_checkout_folders_are_not_named(self) -> None:
        for folder in (self.tmp / "calls", self.places.checkout / "target" / "calls"):
            with self.subTest(folder=folder.name):
                outcome = self.watch(folder)
                self.assertEqual(outcome.proc.returncode, 0, outcome.proc.stderr)
                self.assertEqual(outcome.problems, [])


class FallbackCase(I1341Base):
    def test_d1341fix_a_host_that_refuses_the_memory_read_falls_back_with_the_reason(self) -> None:
        # the capability probe reads a known address of the launcher's memory before the program runs; a host that refuses that read
        # (hidepid, a security module) gets the base's comparison and a named reason, never a red of every watched call
        def refused(pid, addr, size):
            raise PermissionError(errno.EACCES, "Permission denied", f"/proc/{pid}/mem")

        folder = self.places.checkout / "scripts" / "calls"
        folder.mkdir()
        err = io.StringIO()
        with mock.patch("setup_writes.read_memory", refused, create=True), contextlib.redirect_stderr(err):
            outcome = watched_run([sys.executable, "-B", str(WRITER), "calls", str(folder)], env=self.env(), cwd=str(self.tmp),
                                  stdin=subprocess.DEVNULL, timeout=limit(60), places=self.places, tmpdir=self.tmp)
        self.assertEqual(outcome.mode, "fallback", "the listener was used although the memory of the program cannot be read")
        self.assertEqual(outcome.proc.returncode, 0, outcome.proc.stderr)
        if setup_writes.syscall_table()[0] is not None:
            # where the host gives a listener at all, the memory probe is what refused it, and its reason says so
            self.assertIn("/mem", outcome.reason)
            self.assertIn("Permission denied", outcome.reason)
            # the launcher ended after the "no" without running the program (it would end with the exit of its calls under a closed listener)
            self.assertNotIn("launcher exit", outcome.reason)
        lines = [line for line in err.getvalue().splitlines() if line.startswith("WRITES-CHECK ")]
        self.assertEqual(lines, [f"WRITES-CHECK fallback={outcome.reason}"])
        self.assertTrue(any("checkout" in line for line in outcome.problems), "the program ran once, under the base's comparison")

    def test_i1341_the_fallback_prints_one_line_and_runs_the_base_comparison(self) -> None:
        written = self.places.system_tmp / "aws-cli-version.txt"
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            outcome = self.run_watched(writes_to=written, listener=False)
        self.assertEqual(outcome.mode, "fallback")
        lines = [line for line in err.getvalue().splitlines() if line.startswith("WRITES-CHECK ")]
        self.assertEqual(lines, [f"WRITES-CHECK fallback={outcome.reason}"])
        self.assertTrue(outcome.reason)
        self.assertTrue(any(str(self.places.system_tmp) in line for line in outcome.problems), outcome.problems)


class MemoryProbeCase(TmpdirGuard):
    """The test's side of the memory probe, on a socket pair with a stand-in for the read: no process and no file is made."""

    def answer(self, sent: bytes, read=None) -> tuple:
        parent, launcher = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        with parent, launcher:
            launcher.sendall(sent)
            with mock.patch("setup_writes.read_memory", read or (lambda pid, addr, size: b"")):
                reason = setup_writes.probe_memory(parent, 4242)
            launcher.settimeout(5)
            told = launcher.recv(16) if not sent.startswith(b"no:") else b""
        return reason, told

    def test_d1341fix_the_bytes_read_back_let_the_launcher_go(self) -> None:
        seen = []
        reason, told = self.answer(b"4096:setup-writes-mem", lambda pid, addr, size: seen.append((pid, addr, size)) or b"setup-writes-mem")
        self.assertEqual((reason, told), ("", b"go"))
        self.assertEqual(seen, [(4242, 4096, 16)], "the probe reads the launcher's bytes at the address it sent")

    def test_d1341fix_other_bytes_read_back_are_a_fallback_with_the_reason(self) -> None:
        reason, told = self.answer(b"4096:setup-writes-mem", lambda pid, addr, size: b"\0" * size)
        self.assertEqual(told, b"no")
        self.assertIn("other bytes", reason)
        self.assertIn("/proc/4242/mem", reason)

    def test_i1341_a_short_memory_probe_is_a_fallback_with_the_reason(self) -> None:
        # an empty marker reads back as the empty bytes it asked for, and a short one as its own prefix: neither proves the read works
        for sent in (b"4096:", b"4096:setup"):
            with self.subTest(sent=sent):
                reason, told = self.answer(sent, lambda pid, addr, size: b"setup-writes-mem"[:size])
                self.assertEqual((reason, told), ("the launcher sent a short memory probe", b"no"))

    def test_d1341fix_a_launcher_without_a_listener_passes_its_reason_on(self) -> None:
        reason, _told = self.answer(b"no:seccomp refused SECCOMP_GET_NOTIF_SIZES: Invalid argument")
        self.assertEqual(reason, "seccomp refused SECCOMP_GET_NOTIF_SIZES: Invalid argument")


class BindsCase(TmpdirGuard):
    """`setup_writes.py binds`, the program of the bind test, on a stand-in socket module: no socket is made."""

    def test_i1341_the_probe_keeps_the_tcp_port_until_the_port_is_bound_again(self) -> None:
        # a parallel suite can take a port the probe gave back before the bind: the probe holds it, and both share it with SO_REUSEPORT
        events = []
        real = socket.socket

        class Recorder:
            count = 0

            def __init__(self, family, kind):
                Recorder.count += 1
                self.name = f"{'tcp' if family == socket.AF_INET else 'unix'}{Recorder.count}"
                self.family = family

            def setsockopt(self, level, option, value):
                events.append((self.name, "reuseport" if option == socket.SO_REUSEPORT else "reuseaddr"))

            def bind(self, address):
                events.append((self.name, "bind", address if self.family != socket.AF_INET else address[1]))

            def getsockname(self):
                return ("127.0.0.1", 40404)

            def close(self):
                events.append((self.name, "close"))

        with tempfile.TemporaryDirectory(prefix="i1341-binds-", dir=os.environ["TMPDIR"]) as folder, \
                mock.patch.object(setup_writes.socket, "socket", Recorder), mock.patch.object(setup_writes.os, "chdir"):
            self.assertEqual(setup_writes.binds(Path(folder)), 0)
        self.assertIs(socket.socket, real)
        probe_closed = events.index(("tcp1", "close"))
        bound_again = events.index(("tcp4", "bind", 40404))
        self.assertLess(bound_again, probe_closed, f"the probe gave the port back before the bind: {events}")
        self.assertIn(("tcp1", "reuseport"), events[:events.index(("tcp1", "bind", 0))])
        self.assertIn(("tcp4", "reuseport"), events[:bound_again])


class NoTmpdirGuardCase(TmpdirGuard):
    def test_d1341fix_the_case_without_tmpdir_itself_fails_and_makes_nothing_when_tmpdir_is_unset(self) -> None:
        # NoTmpdirCase makes a folder of its own: without TMPDIR that folder would be in the system temp folder, so it must refuse first
        with tempfile.TemporaryDirectory(prefix="i1341-no-tmpdir-guard-", dir=os.environ["TMPDIR"]) as stand_in:
            env = {k: v for k, v in os.environ.items() if k not in ("TMPDIR", "TMP")}
            env["TEMP"] = stand_in  # Python's tempfile takes it when TMPDIR is unset, so this case never touches /tmp
            p = subprocess.run([sys.executable, "-B", "-m", "unittest", "test_i1341_setup_writes.NoTmpdirCase"], capture_output=True, text=True, env=env,  # nosec B603: argument list, no shell, this interpreter and this test file  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
                               cwd=str(HERE), stdin=subprocess.DEVNULL, timeout=limit(RUN_BASE))
            self.assertNotEqual(p.returncode, 0, "NoTmpdirCase passed without TMPDIR: " + p.stdout + p.stderr)
            self.assertIn("TMPDIR is not set", p.stderr)
            self.assertEqual(sorted(os.listdir(stand_in)), [], "nothing was made in the temp folder that stands in for /tmp")


class Openat2ProbeCase(TmpdirGuard):
    """The probe of the openat2 case: a harmless openat2 read of a file of its own under TMPDIR, with a stand-in for the call."""

    def setUp(self) -> None:
        super().setUp()
        td = tempfile.TemporaryDirectory(prefix="i1341-openat2-probe-", dir=os.environ["TMPDIR"])
        self.addCleanup(td.cleanup)
        self.folder = Path(td.name)

    def probe(self, answer: int) -> tuple:
        seen = []

        def call(path: Path) -> int:
            seen.append((path, path.is_file()))
            return answer

        return setup_writes.openat2_missing(self.folder, call=call), seen

    def test_d1341fix_enosys_gives_the_skip_with_a_reason_that_names_enosys_and_the_host(self) -> None:
        reason, seen = self.probe(errno.ENOSYS)
        self.assertIn("ENOSYS", reason)
        self.assertIn(platform.node(), reason)
        self.assertEqual(len(seen), 1, "one probe call")
        path, was_a_file = seen[0]
        self.assertTrue(was_a_file and self.folder in path.parents, "the call opened a file of the probe's own under the folder it was given")
        self.assertEqual(sorted(os.listdir(self.folder)), [], "the probe removed its file")

    def test_d1341fix_success_runs_the_case(self) -> None:
        reason, seen = self.probe(0)
        self.assertEqual(reason, "")
        self.assertEqual(len(seen), 1)

    def test_d1341fix_any_other_answer_runs_the_case(self) -> None:
        for answer in (errno.EPERM, errno.EACCES, errno.EINVAL):
            with self.subTest(answer=errno.errorcode[answer]):
                self.assertEqual(self.probe(answer)[0], "", "only ENOSYS means the host has no openat2")

    def test_d1341fix_the_real_probe_answers_this_host(self) -> None:
        answer = setup_writes.openat2_errno(self.folder / "probe.txt", create=True)
        self.assertIn(answer, (0, errno.ENOSYS), os.strerror(answer) if answer else "")
        self.assertEqual(setup_writes.openat2_missing(self.folder) != "", answer == errno.ENOSYS)

    def test_d1341fix_the_openat2_case_is_skipped_where_the_probe_finds_no_openat2(self) -> None:
        reason = "openat2 answered ENOSYS (Function not implemented) on the host stand-in-host"
        case = CallsCase("test_i1341_an_openat2_read_is_no_write_and_an_openat2_create_is_named")
        result = unittest.TestResult()
        with mock.patch("setup_writes.openat2_missing", return_value=reason, create=True), \
                mock.patch(f"{__name__}.watched_run", side_effect=AssertionError("the case watched a program on a host without openat2")):
            case.run(result)
        self.assertEqual((result.errors, result.failures), ([], []))
        self.assertEqual([why for _case, why in result.skipped], [reason])


class NoTmpdirCase(TmpdirGuard):
    def test_i1341_without_tmpdir_a_case_fails_and_makes_nothing_in_the_system_temp_folder(self) -> None:
        # TEMP stands in for the system temp folder: Python's tempfile takes it when TMPDIR is unset, so this case never touches /tmp
        with tempfile.TemporaryDirectory(prefix="i1341-no-tmpdir-", dir=os.environ.get("TMPDIR")) as stand_in:
            env = {k: v for k, v in os.environ.items() if k not in ("TMPDIR", "TMP")}
            env["TEMP"] = stand_in
            p = subprocess.run([sys.executable, "-B", "-m", "unittest", "test_i1341_setup_writes.ControlCase"], capture_output=True, text=True, env=env,  # nosec B603: argument list, no shell, this interpreter and this test file  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
                               cwd=str(HERE), stdin=subprocess.DEVNULL, timeout=limit(RUN_BASE))
            self.assertNotEqual(p.returncode, 0, p.stdout + p.stderr)
            self.assertIn("TMPDIR is not set", p.stderr)
            self.assertEqual(sorted(os.listdir(stand_in)), [], "nothing was made in the temp folder that stands in for /tmp")


class CleanupCase(I1341Base):
    def test_i1341_the_stand_ins_are_gone_after_the_test(self) -> None:
        self.start_writer(*self.all_targets())
        self.run_watched()
        tmp, shared, session = self.tmp, self.shared, self.tmp.parent
        self.assertTrue(tmp.is_dir() and shared.is_dir())
        self.assertEqual(shared.parent, session, "the stand-ins sit beside the setup's folder")
        if os.environ.get("TMPDIR"):
            self.assertEqual(session, Path(os.environ["TMPDIR"]).resolve(), "both are in the session TMPDIR")
        writer_files = [str(p) for p in shared.rglob("*")]
        self.assertTrue(writer_files and all(p.startswith(str(shared) + os.sep) for p in writer_files))
        self.doCleanups()
        # only the case's own folders are judged: other processes may make and remove folders of the same prefixes in a shared TMPDIR
        self.assertFalse(tmp.exists(), "the setup's TMPDIR and its HOME are gone")
        self.assertFalse(shared.exists(), "the stand-in HOME, /tmp, checkout and the writer's files are gone")


if __name__ == "__main__":
    unittest.main()
