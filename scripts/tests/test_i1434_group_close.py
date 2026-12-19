"""Issue 1434: `GroupProcess.close` waits for the processes it signalled to be gone before it counts what is left.

The b812 resume-client case of `test_setup_update_integration.py` failed at cleanup with `processes of its group or session still running: 1`, alone and under
load, on an aarch64 session. The row it printed was a process of the group that had received SIGKILL and was still exiting: `state=R`, parent 1 and, in most runs,
an empty command line (in others the command of the stand-in `aws` or `sleep`). `close` read /proc once, right after the leader and the reader thread were done,
and counted such a process as a survivor; one read later, about 0.1 s on, the row was gone. The end of the output does not show that every process of the group
has left /proc.

The cases give `close` a process table with a stand-in row of a dying process: one that is gone after a few reads passes, one that never goes still fails the
test with its row. The real group of a small `bash -c` stand-in is ended by the same call.

Run with:
  $HAMH_PYTHON -B -m unittest discover -s scripts/tests -p 'test_i1434_*.py'
"""

from __future__ import annotations

import os
import unittest
from unittest import mock

import setup_waits
from setup_waits import GroupProcess
from test_setup_script import BASH

REAL_TABLE = setup_waits.process_table
DYING_PID = 1 << 22  # PID_MAX_LIMIT of a 64-bit Linux kernel: pid_max is at most this, and process numbers stay below pid_max, so no real process has it


class DyingTable:
    """`process_table` with one more row: a process of the group in state R with no command line, as a process that received SIGKILL shows while it exits. The row is
    shown on the first `reads` reads, and on every read when `reads` is None."""

    def __init__(self, group: int, reads=None) -> None:
        self.group, self.reads, self.calls = group, reads, 0

    def __call__(self, group: int):
        self.calls += 1
        rows = REAL_TABLE(group)
        if group == self.group and (self.reads is None or self.calls <= self.reads):
            rows = rows + [setup_waits.Row(DYING_PID, self.group, self.group, 1, "R", "0", "")]
        return rows


class QuickGone(GroupProcess):
    """A shorter wait for the processes to be gone, so the case whose row never goes ends soon (the limit is still scaled)."""

    GONE = 0.3


def start(case: unittest.TestCase, cls=GroupProcess) -> GroupProcess:
    proc = cls([BASH, "-c", "echo ready; sleep 60"], env=dict(os.environ, LC_ALL="C"), cwd=os.getcwd(), case=case, name="the stand-in")
    proc.wait_ready(lambda: "ready" in proc.text(), 10, "the stand-in to print ready")
    return proc


class CloseWaitsCase(unittest.TestCase):
    def test_i1434_the_stand_in_row_has_a_number_no_process_of_this_host_can_have(self) -> None:
        try:
            pid_max = int(open("/proc/sys/kernel/pid_max", encoding="utf-8").read())
        except (OSError, ValueError):
            pid_max = 1 << 22  # the largest pid_max Linux allows (PID_MAX_LIMIT on a 64-bit kernel)
        self.assertGreaterEqual(DYING_PID, pid_max, "the stand-in row could name a real process: process numbers run up to pid_max - 1")

    def test_i1434_a_signalled_process_that_is_still_exiting_is_waited_for_not_counted(self) -> None:
        proc = start(self)
        table = DyingTable(proc.group, reads=3)
        with mock.patch.object(setup_waits, "process_table", table):
            proc.close()
        self.assertGreater(table.calls, 3, "close counted the survivors before the dying process was gone")
        self.assertEqual(setup_waits.running(proc.group), [], "the group was left running")

    def test_i1434_a_process_that_never_goes_still_fails_the_cleanup_with_its_row(self) -> None:
        proc = start(self, cls=QuickGone)
        with mock.patch.object(setup_waits, "process_table", DyingTable(proc.group)):
            with self.assertRaises(AssertionError) as caught:
                proc.close()
        proc.proc.stdout.close()
        text = str(caught.exception)
        self.assertIn("cleanup of the stand-in left work behind", text)
        self.assertIn("still running: 1", text)
        self.assertIn(f"pid={DYING_PID} ppid=1 pgrp={proc.group} state=R", text)
        self.assertIn("to be gone did not happen within", text, "the failure names what cleanup waited for")
        self.assertEqual(setup_waits.running(proc.group), [], "the real processes of the group were left running")


if __name__ == "__main__":
    unittest.main()
