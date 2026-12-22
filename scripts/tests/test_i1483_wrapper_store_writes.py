"""Issue 1483: the wrappers of the fake aws change its parameter store under the fake's guard and replace the file whole.

Two wrappers of the fake aws of test_deploy.py replaced the deploy lock in `ssm.json` with a truncate and a write and without the guard of the fake
(`ssm-guard.lock`): `AWS_WRAPPER` of test_setup_deploy_settings.py (switch `FAKE_LOCK_REPLACED_AT_PUT`) and `OPEN_WRAPPER` of
test_deploy_b843_lock_open.py (switch `FAKE_STALE_AFTER_OPEN`). The deploy's lock keeper reads the store from a thread through the same wrappers, so a
reader could meet an empty or half-written file. Both now call `store_edit` (the source text `GUARDED_STORE_EDIT` of test_setup_deploy_settings.py).
What these cases hold, without timing, sleeps or retries (no AWS):
- the helper: inside the change the guard is held (a shared flock of a separately opened guard file is refused) and the store still holds its old bytes;
  afterwards the guard is free, a reader that opened the store before the call still reads the old bytes whole, the path holds the new store with the
  other keys kept, the store has a new inode with the file mode of the old one and the guard file the same inode, and no temporary file is left; the temporary file is in the state folder; a change that raises, or a replace that
  fails, leaves the old bytes, a free guard and no temporary file; a missing store raises;
- each wrapper, rendered as its setUp renders it and run with its switch beside a stand-in for the aws it delegates to: it exits 0, a reader that opened
  the store before it still reads the old bytes whole, the store holds the new lock and the other keys with its file mode, the stand-in ran once and saw the store at the
  moment the wrapper's design names (after the edit for `AWS_WRAPPER`, before it for `OPEN_WRAPPER`), no `ssm-meta.json` and no temporary file appear;
- the wiring: each wrapper names `ssm.json` only inside the helper's text, writes it with no `open(p, "w")`, and its switch's branch calls `store_edit`.
"""

from __future__ import annotations

import ast
import fcntl
import importlib.util
import json
import os
import shutil
import stat
import subprocess  # nosec B404: the test starts the rendered wrappers with argument lists, never a shell
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import test_deploy_b843_lock_open as lo  # noqa: E402
import test_setup_deploy_settings as ds  # noqa: E402

LOCK = "/hamh/direct/deploy-lock"
SETTINGS = "/hamh/direct/settings"
OTHER_KEY = "/hamh/direct/release-version"
OLD = "\n".join(("token=" + "b" * 32, "holder=ci-host:4242", "route=runner", "started=2026-11-10T16:00:00Z", "commit=" + "c" * 40, "build=hamh-setup-runner:1"))
NEW = "\n".join(("token=" + "e" * 32, "holder=other-host:77", "route=local", "started=2026-11-10T16:40:00Z", "commit=" + "e" * 40, "build="))

STORE_MODE = 0o640

# The stand-in for the aws a wrapper hands the call to: it records the deploy lock it finds in ssm.json and its arguments, and exits 0.
STAND_IN = r'''import json, os, sys
st = os.environ["FAKE_STATE"]
with open(os.path.join(st, "ssm.json")) as f:
    seen = json.load(f).get("/hamh/direct/deploy-lock")
with open(os.path.join(st, "stand-in-calls.jsonl"), "a") as f:
    f.write(json.dumps({"lock": seen, "args": sys.argv[1:]}) + "\n")
'''


def rendered(body: str) -> str:
    """A wrapper as the setUp of its test file writes it: the first `/usr/bin/env python3` replaced by this interpreter."""
    return body.replace("/usr/bin/env python3", sys.executable, 1)


class StoreDir(unittest.TestCase):
    """A state folder of the fake aws in the scratch directory, seeded with a store that holds the old lock and an unrelated key."""

    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="i1483-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.st = self.tmp / "state"
        self.st.mkdir()
        self.store = self.st / "ssm.json"
        self.guard = self.st / "ssm-guard.lock"
        self.store.write_text(json.dumps({LOCK: OLD, OTHER_KEY: "5.75"}))
        self.guard.write_text("")
        # A mode that neither mkstemp (0600) nor a new file under the usual umask (0644, 0664) gives: a replaced store keeps the mode it had.
        self.store.chmod(STORE_MODE)
        self.old_bytes = self.store.read_bytes()

    def early_reader(self):
        """The store opened before the write and not read yet: a reader that the write meets half way."""
        return self.enterContext(open(self.store, "rb"))

    def guard_is_free(self) -> bool:
        with open(self.guard, "w", encoding="utf-8") as g:
            try:
                fcntl.flock(g, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False
            fcntl.flock(g, fcntl.LOCK_UN)
        return True

    def leftovers(self) -> list:
        return sorted(n for n in os.listdir(self.st) if n.endswith(".tmp") or n.startswith(".store-edit-"))


class HelperCase(StoreDir):
    """T1: `store_edit` of `GUARDED_STORE_EDIT`, loaded from a file of its text into this process."""

    def helper(self):
        src = self.tmp / "store_edit_under_test.py"
        src.write_text(ds.GUARDED_STORE_EDIT)
        spec = importlib.util.spec_from_file_location("store_edit_under_test", src)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        return mod.store_edit

    def test_i1483_the_helper_holds_the_guard_while_it_reads_and_replaces_the_store_whole(self) -> None:
        store_edit = self.helper()
        early = self.early_reader()
        store_ino, guard_ino = os.stat(self.store).st_ino, os.stat(self.guard).st_ino
        inside = {}

        def change(d: dict) -> None:
            # The interleaving point: the store has been read and is about to be replaced.
            with open(self.guard, "w", encoding="utf-8") as probe:
                try:
                    fcntl.flock(probe, fcntl.LOCK_SH | fcntl.LOCK_NB)
                    inside["refused"] = False
                    fcntl.flock(probe, fcntl.LOCK_UN)
                except BlockingIOError:
                    inside["refused"] = True
            inside["bytes"] = self.store.read_bytes()
            inside["store"] = dict(d)
            d[LOCK] = NEW

        store_edit(str(self.st), change)
        self.assertTrue(inside["refused"], "a reader's shared lock of the guard is refused while the helper reads and replaces the store")
        self.assertEqual(inside["bytes"], self.old_bytes, "the store holds its old bytes whole until it is replaced")
        self.assertEqual(inside["store"], {LOCK: OLD, OTHER_KEY: "5.75"}, "the change gets the store as it was read")
        self.assertTrue(self.guard_is_free(), "the guard is released before store_edit returns")
        self.assertEqual(early.read(), self.old_bytes, "a reader that opened the store before the write reads the old store whole")
        self.assertEqual(json.loads(self.store.read_text()), {LOCK: NEW, OTHER_KEY: "5.75"}, "the new lock, and the other key kept")
        self.assertNotEqual(os.stat(self.store).st_ino, store_ino, "the store is a new file moved over the old one")
        self.assertEqual(os.stat(self.guard).st_ino, guard_ino, "the guard file is never replaced")
        self.assertEqual(stat.S_IMODE(os.stat(self.store).st_mode), STORE_MODE, "the new store keeps the file mode of the old one")
        self.assertEqual(self.leftovers(), [])
        self.assertEqual(sorted(os.listdir(self.st)), ["ssm-guard.lock", "ssm.json"])

    def test_i1483_a_change_that_raises_leaves_the_old_store_and_a_free_guard(self) -> None:
        store_edit = self.helper()
        store_ino = os.stat(self.store).st_ino

        def change(d: dict) -> None:
            d[LOCK] = NEW
            raise KeyError("FAKE_LOCK_OTHER")

        with self.assertRaises(KeyError):
            store_edit(str(self.st), change)
        self.assertEqual(self.store.read_bytes(), self.old_bytes)
        self.assertEqual(os.stat(self.store).st_ino, store_ino)
        self.assertTrue(self.guard_is_free())
        self.assertEqual(self.leftovers(), [])

    def test_i1483_a_replace_that_fails_removes_its_temporary_file(self) -> None:
        store_edit = self.helper()
        moved, folders = [], []

        def refuse(src, dst):
            moved.append((os.path.basename(src), os.path.exists(src)))
            folders.append((os.path.dirname(os.path.abspath(src)), os.path.abspath(dst)))
            raise OSError("the replace is refused")

        with mock.patch("os.replace", refuse), self.assertRaises(OSError):
            store_edit(str(self.st), lambda d: d.update({LOCK: NEW}))
        self.assertEqual(len(moved), 1)
        name, existed = moved[0]
        self.assertTrue(existed, "the new store was written to a temporary file first")
        self.assertTrue(name.startswith(".store-edit-") and name.endswith(".tmp"), name)
        self.assertFalse(name.startswith("ssm.json"), "the state snapshots list the files whose names start with ssm.json")
        self.assertEqual(folders, [(str(self.st.resolve()), str(self.store.resolve()))],
                         "the temporary file is in the state folder, so os.replace stays on one file system and is atomic")
        self.assertEqual(self.store.read_bytes(), self.old_bytes)
        self.assertTrue(self.guard_is_free())
        self.assertEqual(self.leftovers(), [])

    def test_i1483_a_missing_store_raises(self) -> None:
        store_edit = self.helper()
        self.store.unlink()
        with self.assertRaises(FileNotFoundError):
            store_edit(str(self.st), lambda d: d.update({LOCK: NEW}))
        self.assertFalse(self.store.exists())
        self.assertTrue(self.guard_is_free())
        self.assertEqual(self.leftovers(), [])


class WrapperCase(StoreDir):
    """T2: each wrapper, rendered as its setUp renders it, run with its switch beside a stand-in for the aws it hands the call to."""

    def run_wrapper(self, body: str, args: list, **env: str) -> subprocess.CompletedProcess:
        wrapper = self.tmp / "aws-wrapper"
        wrapper.write_text(rendered(body))
        stand_in = self.tmp / "stand-in-aws.py"
        stand_in.write_text(STAND_IN)
        full = {"PATH": os.environ.get("PATH", ""), "HOME": os.environ.get("HOME", str(self.tmp)), "FAKE_STATE": str(self.st),
                "FAKE_AWS_REAL": str(stand_in), "FAKE_WRAPPED_AWS": str(stand_in), **env}
        return subprocess.run([sys.executable, str(wrapper), *args], capture_output=True, text=True, env=full, timeout=120)  # nosec B603: argument list, no shell, the wrapper this case rendered  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here: the interpreter, the wrapper this case wrote and fixed test words, never a shell string

    def stand_in_calls(self) -> list:
        p = self.st / "stand-in-calls.jsonl"
        return [json.loads(line) for line in p.read_text().splitlines()] if p.exists() else []

    def assert_replaced_whole(self, proc: subprocess.CompletedProcess, early, store_ino: int) -> None:
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(early.read(), self.old_bytes, "a reader that opened the store before the wrapper's write reads the old store whole")
        self.assertEqual(json.loads(self.store.read_text()), {LOCK: NEW, OTHER_KEY: "5.75"}, "the new lock, and the other key kept")
        self.assertNotEqual(os.stat(self.store).st_ino, store_ino, "the store is a new file moved over the old one")
        self.assertEqual(stat.S_IMODE(os.stat(self.store).st_mode), STORE_MODE, "the new store keeps the file mode of the old one")
        self.assertFalse((self.st / "ssm-meta.json").exists(), "the wrapper writes no metadata of the store")
        self.assertEqual(self.leftovers(), [])

    def test_i1483_aws_wrapper_replaces_the_lock_whole_before_it_hands_the_put_on(self) -> None:
        early = self.early_reader()
        store_ino = os.stat(self.store).st_ino
        args = ["ssm", "put-parameter", "--name", SETTINGS, "--type", "String", "--value", "status=deployed", "--overwrite"]
        proc = self.run_wrapper(ds.AWS_WRAPPER, args, FAKE_LOCK_REPLACED_AT_PUT=SETTINGS, FAKE_LOCK_OTHER=NEW)
        self.assert_replaced_whole(proc, early, store_ino)
        self.assertEqual(self.stand_in_calls(), [{"lock": NEW, "args": args}], "the put is handed on once, after the other deploy's lock is in place")

    def test_i1483_open_wrapper_replaces_the_lock_whole_after_the_open_returns(self) -> None:
        early = self.early_reader()
        store_ino = os.stat(self.store).st_ino
        args = ["ssm", "put-parameter", "--name", LOCK, "--type", "String", "--value", OLD + "\ndeploys=no", "--overwrite"]
        proc = self.run_wrapper(lo.OPEN_WRAPPER, args, FAKE_STALE_AFTER_OPEN=NEW)
        self.assert_replaced_whole(proc, early, store_ino)
        self.assertEqual(self.stand_in_calls(), [{"lock": OLD, "args": args}], "the open is handed on once, and the caller's write comes after it")
        self.assertTrue((self.st / "stale-write-done").is_file())


class WiringCase(unittest.TestCase):
    """T3: the two wrappers write the store only through the helper, and their switches' branches call it."""

    WRAPPERS = (("AWS_WRAPPER", ds, "FAKE_LOCK_REPLACED_AT_PUT"), ("OPEN_WRAPPER", lo, "FAKE_STALE_AFTER_OPEN"))

    def test_i1483_each_wrapper_names_the_store_only_inside_the_helper(self) -> None:
        self.assertIn("ssm.json", getattr(ds, "GUARDED_STORE_EDIT", ""), "the helper's text names the store it edits")
        for name, module, _ in self.WRAPPERS:
            with self.subTest(wrapper=name):
                text = rendered(getattr(module, name))
                self.assertTrue(text.startswith("#!" + sys.executable + "\n"), "the shebang stays the first text of the wrapper")
                self.assertEqual(text.count(ds.GUARDED_STORE_EDIT), 1, "the wrapper carries the helper's text once")
                rest = text.replace(ds.GUARDED_STORE_EDIT, "", 1)
                self.assertNotIn("ssm.json", rest)
                self.assertNotIn('open(p, "w")', rest)

    def test_i1483_each_switch_branch_calls_store_edit_before_it_hands_on_or_ends(self) -> None:
        for name, module, switch in self.WRAPPERS:
            with self.subTest(wrapper=name):
                tree = ast.parse(rendered(getattr(module, name)))
                branches = [n for n in tree.body if isinstance(n, ast.If) and switch in ast.unparse(n.test)]
                self.assertEqual(len(branches), 1, f"one branch of {switch}")
                calls = [ast.unparse(c.func) for stmt in branches[0].body for c in ast.walk(stmt) if isinstance(c, ast.Call)]
                self.assertIn("store_edit", calls)
                if name == "OPEN_WRAPPER":
                    self.assertLess(calls.index("subprocess.call"), calls.index("store_edit"), "the caller's write comes after the open returns")
                    self.assertLess(calls.index("store_edit"), calls.index("sys.exit"))
                else:
                    execs = [n for n in tree.body if isinstance(n, ast.Expr) and isinstance(n.value, ast.Call) and ast.unparse(n.value.func) == "os.execv"]
                    self.assertEqual(len(execs), 1)
                    self.assertLess(branches[0].lineno, execs[0].lineno, "the edit ends before the wrapper execs the real fake")


if __name__ == "__main__":
    unittest.main()
