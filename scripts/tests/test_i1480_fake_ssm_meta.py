"""Issue 1480: the parameter store of the fake aws in test_deploy.py never hands a reader half of a file.

The deploy renews its lock from a thread while it reads and writes parameters, and the fake's put-parameter rewrote `ssm-meta.json` (the Version and
LastModifiedDate of each parameter) in place, truncate and then write, while get-parameter read that file outside the guard. What these cases hold, on the
fake aws that `test_deploy.DeployCase` renders (no AWS):
- many put-parameter calls of one name beside many get-parameter calls of the same name: no get-parameter fails, none prints a decode error, and every answer is
  one complete JSON reply with the name, a value one of the puts wrote, a version and a time;
- a store that has no `ssm-meta.json` yet still answers get-parameter, as version 1;
- the Value and the Version of each get-parameter answer come from one put, as in SSM (the review of issue 1480: a put replaces `ssm-meta.json` before `ssm.json`).
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess  # nosec B404: the test starts the fake aws of test_deploy.py with argument lists, never a shell
import sys
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import test_deploy as td  # noqa: E402

NAME = "/hamh/direct/release-version"
WRITERS, READERS, CALLS = 6, 6, 25
# The puts of the one writer of the pairing case, which puts v1, v2, ... in order.
PAIR_PUTS = 60
# Other parameters of the store, so each write of ssm-meta.json takes long enough for a reader to meet it.
OTHERS = 20000


class FakeSsmMetaCase(td.DeployCase):
    """The fake aws of DeployCase, called straight: put-parameter and get-parameter of one name at once."""

    def setUp(self) -> None:
        super().setUp()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.env = {"PATH": os.environ.get("PATH", ""), "HOME": os.environ.get("HOME", str(self.tmp)), "FAKE_STATE": str(self.state),
                    "FAKE_FIXTURE_DIR": str(Path(__file__).resolve().parent)}

    def aws(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run([sys.executable, self.bins["aws"], *args], capture_output=True, text=True, env=self.env, timeout=120)  # nosec B603: argument list, no shell, the fake aws of test_deploy.py  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here: the interpreter, the fake aws this case wrote and fixed test words, never a shell string

    def seed(self) -> None:
        store = {NAME: "5.75"}
        meta = {NAME: {"version": 1, "at": time.time()}}
        for i in range(OTHERS):
            store[f"/hamh/direct/other/p{i:05d}"] = f"value-{i}"
            meta[f"/hamh/direct/other/p{i:05d}"] = {"version": 1, "at": time.time()}
        (self.state / "ssm.json").write_text(json.dumps(store))
        (self.state / "ssm-meta.json").write_text(json.dumps(meta))

    def test_i1480_a_get_parameter_beside_put_parameter_calls_of_the_same_name_always_reads_a_whole_store(self) -> None:
        self.seed()
        written = {"5.75"} | {f"5.75-w{w}-{n}" for w in range(WRITERS) for n in range(CALLS)}
        puts, gets, lock = [], [], threading.Lock()

        def writer(w: int) -> None:
            for n in range(CALLS):
                proc = self.aws("ssm", "put-parameter", "--name", NAME, "--type", "String", "--value", f"5.75-w{w}-{n}", "--overwrite")
                with lock:
                    puts.append(proc)

        def reader() -> None:
            for _ in range(CALLS):
                proc = self.aws("ssm", "get-parameter", "--name", NAME)
                with lock:
                    gets.append(proc)

        threads = [threading.Thread(target=writer, args=(w,)) for w in range(WRITERS)] + [threading.Thread(target=reader) for _ in range(READERS)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(len(puts), WRITERS * CALLS)
        self.assertEqual(len(gets), READERS * CALLS)
        for proc in puts:
            self.assertEqual(proc.returncode, 0, "a put-parameter failed: " + proc.stderr[-400:])
        torn = [p.stderr.strip().splitlines()[-1] for p in gets if "JSONDecodeError" in p.stderr]
        self.assertEqual(torn, [], f"{len(torn)} of {len(gets)} get-parameter calls read a half-written store")
        for proc in gets:
            self.assertEqual(proc.returncode, 0, "a get-parameter failed: " + proc.stderr[-400:])
            reply = json.loads(proc.stdout)
            parameter = reply["Parameter"]
            self.assertEqual(set(parameter), {"Name", "Value", "Version", "LastModifiedDate"}, proc.stdout)
            self.assertEqual(parameter["Name"], NAME)
            self.assertIn(parameter["Value"], written)
            self.assertIsInstance(parameter["Version"], int)
            self.assertGreaterEqual(parameter["Version"], 1)
        final = json.loads(self.aws("ssm", "get-parameter", "--name", NAME).stdout)["Parameter"]
        self.assertEqual(final["Version"], 1 + WRITERS * CALLS, "every put under --overwrite raised the version by one")
        meta = json.loads((self.state / "ssm-meta.json").read_text())
        self.assertEqual(len(meta), OTHERS + 1, "the other parameters' metadata is kept")

    def test_i1480_a_store_without_ssm_meta_json_answers_get_parameter_as_version_1(self) -> None:
        (self.state / "ssm.json").write_text(json.dumps({NAME: "5.75"}))
        proc = self.aws("ssm", "get-parameter", "--name", NAME)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        parameter = json.loads(proc.stdout)["Parameter"]
        self.assertEqual((parameter["Name"], parameter["Value"], parameter["Version"]), (NAME, "5.75", 1))
        self.assertFalse((self.state / "ssm-meta.json").exists(), "a read writes no metadata file")

    def test_i1480_each_get_parameter_answer_pairs_a_value_with_the_version_of_the_same_put(self) -> None:
        # The review of issue 1480: a put changes ssm-meta.json and ssm.json, and get-parameter reads both. As in SSM, the Value and the Version of one answer
        # come from one write: value v<k> is the k-th put after the seed (version 1), so it is version k + 1.
        self.seed()
        store = json.loads((self.state / "ssm.json").read_text())
        store[NAME] = "v0"
        (self.state / "ssm.json").write_text(json.dumps(store))
        gets, puts, lock, done = [], [], threading.Lock(), threading.Event()

        def writer() -> None:
            # Collects each put's result under the lock; the main thread asserts them after the join, so a failed put fails the test there.
            try:
                for k in range(1, PAIR_PUTS + 1):
                    proc = self.aws("ssm", "put-parameter", "--name", NAME, "--type", "String", "--value", f"v{k}", "--overwrite")
                    with lock:
                        puts.append(proc)
            finally:
                done.set()

        def reader() -> None:
            # Reads for as long as the writer puts, so every put has readers beside it.
            while not done.is_set():
                proc = self.aws("ssm", "get-parameter", "--name", NAME)
                with lock:
                    gets.append(proc)

        threads = [threading.Thread(target=writer)] + [threading.Thread(target=reader) for _ in range(READERS)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertTrue(puts, "the writer put")
        for proc in puts:
            self.assertEqual(proc.returncode, 0, proc.stderr[-400:])
        answers = []
        self.assertGreater(len(gets), PAIR_PUTS, "the readers read beside the puts")
        for proc in gets:
            self.assertEqual(proc.returncode, 0, "a get-parameter failed: " + proc.stderr[-400:])
            parameter = json.loads(proc.stdout)["Parameter"]
            answers.append((parameter["Value"], parameter["Version"]))
        mismatched = [(value, version) for value, version in answers if version != int(value[1:]) + 1]
        self.assertEqual(mismatched, [], f"{len(mismatched)} of {len(answers)} answers pair a value with the version of another put")


# FakeSsmMetaCase borrows the fakes and helpers of test_deploy.DeployCase, not its cases: test_deploy.py runs those.
for _name in [n for n in dir(td.DeployCase) if n.startswith("test")]:
    setattr(FakeSsmMetaCase, _name, None)


if __name__ == "__main__":
    unittest.main()
