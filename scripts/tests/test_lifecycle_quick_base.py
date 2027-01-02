"""Issue 1171: on the quick path the self-check judges only the run's own commits for LC-4 (tests kept).

A quick-path run writes no goal card, so it names no Base commit, and LC-4 of `lifecycle_check.py` read the whole history: test files that
commits from long before the run had deleted turned a correct quick delivery red. On the quick path the script now takes the base from
`--base`, else the Base commit of a goal card, else the reflog of the clone (the commit HEAD pointed to before the first commit made in it),
and marks LC-4 NA when none of them names one. The eight steps keep their rule (the whole history unless a base is named).

  ClonedQuickCase   a clone whose earlier history deleted a test file and added a skip: the run's quick commit passes LC-4, and a test the
                    run itself deletes still fails it, naming only the run's file
  NoReflogCase      no reflog: `--base` limits LC-4 to the commits after it; without it LC-4 reads NA and names `--base`
  FullPathCase      the same clone checked as the eight steps still judges the whole history
  CallerGitConfigCase  git configuration in the environment of the caller (reflogs off) does not reach the repositories built here

Python standard library only; needs git and no network. Run:
  python3 -m unittest discover -s scripts/tests -p test_lifecycle_quick_base.py
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess  # nosec B404: tests start the script under test and git with argument lists, never a shell
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from test_lifecycle_check import SCRIPT, git, git_env

CALC = "def add(a, b):\n    return a + b\n"
FIXED = "def add(a, b):\n    return int(a) + int(b)\n"
TEST = "import unittest\nimport calc\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(calc.add(2, 3), 5)\n"
TEST_FIX = TEST + "\n    def test_strings(self):\n        self.assertEqual(calc.add('2', '3'), 5)\n"
OLD = "import unittest\n\n\nclass Old(unittest.TestCase):\n    def test_old(self):\n        self.assertTrue(True)\n"
SKIPPED = "import unittest\n\n\nclass Slow(unittest.TestCase):\n    @unittest.skip('slow')\n    def test_slow(self):\n        self.assertTrue(True)\n"
README = "# Calc\n\nRun `python3 -c \"import calc; print(calc.add(1, 2))\"`.\n"
BODY = "add() turns string input into numbers.\nWhy: callers pass text from the form.\nEvidence: python3 -m unittest discover -s tests: 2 tests OK.\n"


def run(repo: Path, *extra: str) -> tuple:
    done = subprocess.run([sys.executable, "-I", "-B", str(SCRIPT), "--repo", str(repo), *extra], capture_output=True, text=True)  # nosec B603: argument list, no shell  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
    return done.returncode, done.stdout


def lc4(out: str) -> str:
    match = re.search(r"(?m)^LC-4 tests-kept .*$", out)
    return match.group(0) if match else ""


def write(repo: Path, files: dict) -> None:
    for rel, text in files.items():
        (repo / rel).parent.mkdir(parents=True, exist_ok=True)
        (repo / rel).write_text(text)


class Repos:
    """An upstream project whose own history deleted a test file and added a skip, and a clone of it in which the run makes one quick commit."""

    def __init__(self, root: Path) -> None:
        home = root / "home"
        home.mkdir()
        self.env = git_env(str(home))
        self.origin = root / "origin"
        self.origin.mkdir()
        git(self.origin, self.env, "init", "-q")
        write(self.origin, {"calc.py": CALC, "tests/test_calc.py": TEST, "tests/test_old.py": OLD, "README.md": README})
        self.commit(self.origin, "Initial commit")
        git(self.origin, self.env, "rm", "-q", "tests/test_old.py")
        self.commit(self.origin, "Drop the old test")
        self.old_delete = git(self.origin, self.env, "rev-parse", "HEAD").strip()
        write(self.origin, {"tests/test_slow.py": SKIPPED})
        self.commit(self.origin, "Skip the slow test")
        self.repo = root / "repo"
        git(root, self.env, "clone", "-q", str(self.origin), str(self.repo))
        self.base = git(self.repo, self.env, "rev-parse", "HEAD").strip()
        # TRIGGER PRESENT: the clone has the reflog the quick path reads.
        assert "clone: from" in git(self.repo, self.env, "log", "-g", "--format=%gs", "HEAD", "--"), "the clone wrote no reflog"

    def commit(self, repo: Path, message: str) -> None:
        git(repo, self.env, "add", "-A")
        git(repo, self.env, "commit", "-q", "-m", message)

    def quick_commit(self, delete_test: bool = False) -> None:
        write(self.repo, {"calc.py": FIXED})
        if delete_test:
            git(self.repo, self.env, "rm", "-q", "tests/test_calc.py")
        else:
            write(self.repo, {"tests/test_calc.py": TEST_FIX})
        self.commit(self.repo, "calc: add numbers given as text\n\n" + BODY + "\nFlow: quick")

    def drop_reflog(self) -> None:
        shutil.rmtree(self.repo / ".git" / "logs")


class Base(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="i1171-quick-base-")
        self.repos = Repos(Path(self.tmp.name))

    def tearDown(self) -> None:
        self.tmp.cleanup()


class ClonedQuickCase(Base):
    def test_i1171_an_old_test_deletion_before_the_run_does_not_fail_a_quick_run(self) -> None:
        self.repos.quick_commit()
        # TRIGGER PRESENT: the history the run started from deleted a test file and added a skip.
        log = git(self.repos.repo, self.repos.env, "log", "--name-status", "--format=%H")
        self.assertIn("D\ttests/test_old.py", log)
        code, out = run(self.repos.repo)
        self.assertEqual(out.splitlines()[0], "FLOW quick (the Flow line of the last commit)", out)
        self.assertTrue(lc4(out).startswith("LC-4 tests-kept PASS: "), out)
        self.assertNotIn("test_old.py", out)
        self.assertNotIn("test_slow.py", out)
        self.assertIn("since %s, from the reflog" % self.repos.base[:7], lc4(out))
        self.assertEqual(code, 0, out)

    def test_i1171_a_test_the_quick_run_deletes_still_fails_and_only_it_is_named(self) -> None:
        self.repos.quick_commit(delete_test=True)
        code, out = run(self.repos.repo)
        self.assertEqual(code, 1, out)
        self.assertTrue(lc4(out).startswith("LC-4 tests-kept FAIL: test file deleted: tests/test_calc.py ("), out)
        self.assertNotIn("test_old.py", out)
        self.assertNotIn(self.repos.old_delete[:7], lc4(out))

    def test_i1552_a_skip_the_quick_run_took_out_again_is_a_note_beside_a_skip_of_the_base(self) -> None:
        # The reflog's base holds a skip of its own: read from any other start, the diff would show it as one the run left.
        self.repos.quick_commit()
        for text, subject in ((SKIPPED, "Park a test"), (TEST_FIX, "Run it again")):
            write(self.repos.repo, {"tests/test_calc.py": text})
            self.repos.commit(self.repos.repo, subject + "\n\n" + BODY + "\nFlow: quick")
        code, out = run(self.repos.repo)
        self.assertRegex(lc4(out), r"^LC-4 tests-kept PASS: .*; note: skip or xfail added and taken out again: tests/test_calc\.py ")
        self.assertEqual(code, 0, out)


class NoReflogCase(Base):
    def test_i1171_the_base_option_limits_lc4_on_the_quick_path(self) -> None:
        self.repos.quick_commit()
        self.repos.drop_reflog()
        code, out = run(self.repos.repo, "--base", self.repos.base)
        self.assertTrue(lc4(out).startswith("LC-4 tests-kept PASS: "), out)
        self.assertIn("since %s, from --base" % self.repos.base[:7], lc4(out))
        self.assertEqual(code, 0, out)

    def test_i1171_without_a_known_base_lc4_is_not_applicable_on_the_quick_path(self) -> None:
        self.repos.quick_commit()
        self.repos.drop_reflog()
        code, out = run(self.repos.repo)
        self.assertTrue(lc4(out).startswith("LC-4 tests-kept NA: "), out)
        self.assertIn("--base", lc4(out))
        self.assertNotIn("test_old.py", out)
        self.assertEqual(code, 0, out)


class FullPathCase(Base):
    def test_i1171_the_eight_steps_still_judge_the_whole_history_without_a_base(self) -> None:
        # Regression guard: passes before the change. The eight steps name their base on the goal card; without one LC-4 reads every commit.
        self.repos.quick_commit()
        code, out = run(self.repos.repo, "--flow", "full")
        self.assertIn("LC-4 tests-kept FAIL: test file deleted: tests/test_old.py (%s)" % self.repos.old_delete[:7], out)
        self.assertEqual(code, 1, out)


class CallerGitConfigCase(unittest.TestCase):
    def test_i1171_git_configuration_in_the_callers_environment_does_not_remove_the_reflog(self) -> None:
        # A caller that turns reflogs off for its own git (GIT_CONFIG_PARAMETERS, or GIT_CONFIG_COUNT and its pairs) must not reach the repositories
        # these cases build: without a reflog the quick path has no base and every case would test the NA branch instead.
        for extra in ({"GIT_CONFIG_PARAMETERS": "'core.logallrefupdates'='false'"},
                      {"GIT_CONFIG_COUNT": "1", "GIT_CONFIG_KEY_0": "core.logAllRefUpdates", "GIT_CONFIG_VALUE_0": "false"}):
            with self.subTest(env=sorted(extra)), tempfile.TemporaryDirectory(prefix="i1171-caller-config-") as tmp, mock.patch.dict(os.environ, extra):
                repos = Repos(Path(tmp))
                repos.quick_commit()
                self.assertTrue(lc4(run(repos.repo)[1]).startswith("LC-4 tests-kept PASS: "))


if __name__ == "__main__":
    unittest.main()
