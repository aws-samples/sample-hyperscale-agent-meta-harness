"""The self-check script of the lifecycle pack reads the patch of the history a line at a time, so its memory does not follow the size of the history.

The script held the text of `git log -p` over the whole history at once, and a split list of its lines on top. A history that adds a data file
of hundreds of MiB made the check use several times that much memory, and a machine with 8 GB killed it before it printed a line. These cases
hold the script to the new reading:

  PeakMemoryCase       the script, run as a process on a repository whose history adds a data file, keeps its peak resident memory below
                       the size of that file (git's own memory is not counted: it runs in a process of its own)
  ReadingCase          test_changes on a generated stream of 16 MiB holds one line at a time; on a repository with no commit, where git
                       fails, it gives the empty result
  GeneratedOutputCase  test_changes gives what the one of the earlier text gives on the same generated git output (test and other files,
                       deletions, skips, assertions, test-fix: subjects, CR LF and lone CR, bytes that are no UTF-8, long lines, lines between
                       a commit header and its first file, a failed git)
  SameVerdictsCase     the script prints what its earlier text (pack 1.19.0, in fixtures/lifecycle/pack-earlier/) prints, byte for byte with
                       the same exit code, on the golden repository and on every variant of test_lifecycle_check.py, and on histories with
                       CR LF and CR in test files, bytes that are no UTF-8, binary files, long lines in a data file and in a test file, a
                       merge, a commit that starts test-fix:, paths with a space, a letter outside ASCII and a tab, and no commit

Python standard library only; needs git and no network. Run:
  python3 -m unittest discover -s scripts/tests -p test_lifecycle_check_stream.py
"""

from __future__ import annotations

import hashlib
import importlib.util
import io
import random
import subprocess  # nosec B404: tests start the scripts under test and git with argument lists, never a shell
import sys
import tempfile
import tracemalloc
import types
import unittest
from pathlib import Path

from test_lifecycle_check import BROKEN, HARMLESS, I1552_HARMLESS, REPO, SCRIPT, SCRIPTS_THAT_ARE_CODE, build, git, git_env

EARLIER = REPO / "fixtures" / "lifecycle" / "pack-earlier" / "1.19.0-lifecycle_check.py.txt"
MIB = 1024 * 1024
# The size of the data file of the memory case: large beside what the script needs for itself, small enough for a test.
DATA_BYTES = 48 * MIB
# Lines longer than this are written into the unusual histories (the size of a Linux pipe's buffer).
LONG = 64 * 1024
# Runs a script and prints the peak resident memory of its own process on standard error, in KiB. On Linux that is VmHWM of /proc/self/status, the
# high-water mark of the memory of this process since its exec: ru_maxrss also counts the memory the parent held when it started the process, so a test
# process that had grown would show its own size. Elsewhere ru_maxrss is all there is (macOS gives bytes).
PEAK_WRAPPER = """import resource, runpy, sys
script = sys.argv[1]
sys.argv = sys.argv[1:]
code = 0
try:
    runpy.run_path(script, run_name="__main__")
except SystemExit as stop:
    code = stop.code
peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // (1024 if sys.platform == "darwin" else 1)
try:
    with open("/proc/self/status") as status:
        peak = next(int(line.split()[1]) for line in status if line.startswith("VmHWM:"))
except (OSError, StopIteration):
    pass
sys.stderr.write("PEAK-KIB %d\\n" % peak)
sys.exit(code)
"""
# The copies that load() imports: a text with the suffix .txt has no loader of its own, and a copy keeps a cache file of the import away
# from the texts in the repository. The folder goes when the test process ends.
LOADED = tempfile.TemporaryDirectory(prefix="lifecycle-stream-load-")


def load(path: Path, name: str):
    """The script, or its earlier text, as a module, to call its functions in this process."""
    copy = Path(LOADED.name) / (name + ".py")
    copy.write_bytes(path.read_bytes())
    spec = importlib.util.spec_from_file_location(name, str(copy))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# Pack 1.21.0 changed LC-5 on purpose (issues 1127 and 1098: it judges the last test run, not the self-check, the scanner kit or a run at BASE). On these variants the
# two scripts differ in the LC-5 line, the summary line and the exit code, and agree on every other line.
LC5_CHANGED = {
    "run log ends with a green self-check after a red test run",
    "run log holds no test run but the self-check",
    "run log ends with a red self-check after a green test run",
    "run log ends with a red scanner kit row after a green test run",
    "run log holds only a run at BASE",
    "run log ends with a red run at BASE after a green test run",
}

# Pack 1.27.0 changed LC-4 on purpose (issue 1288: with a known base the count is compared with the level at the base, and a skip call that says NOT RUN is
# named, not failed). On these variants the two scripts differ in the LC-4 line, and in the summary line and exit code when the verdict moved, and agree on every other line.
LC4_CHANGED = {
    "with a named base the run drops assertions it added and ends above the base level",
    "with a named base the run adds a skipTest call that reports NOT RUN",
    "pytest.skip and t.Skip calls that report NOT RUN",
    "with a named base the run ends below the base level",
    "guarded NOT RUN skipTest call in a base test",
    # Issue 1431: a move under a test folder and a deleted fixture copy are no deleted test (pack 1.32.0).
    "fixture servers moved to new snapshot folders in one commit",
    "test file deleted and added in a new folder in the next commit",
    "with a named base a test file added in a new folder and the old one deleted next",
    "fixture copy of an earlier script added and deleted",
    "test file deleted and its copy added by a test-fix commit",
    "two test files of one name deleted and one copy added",
}

# Pack 1.30.0 changed LC-2 on purpose (issue 1372: a header equal to the first is skipped, a header unlike it is named by its line, and with a named base a
# problem of an inherited row is a note). On these variants the two scripts differ in the LC-2 line, and in the summary line and exit code when the verdict
# moved, and agree on every other line.
LC2_CHANGED = {
    "context index with a second table that repeats the header",
    "with a named base the context index inherits a repeated header and a row without a date",
    "with a named base the context index inherits a header unlike the first",
    "context table with a second header unlike the first",
}

# Pack 1.31.0 changed LC-7 on purpose,
# and so did the path-limit note of issue 1442 (a goal check that limits the changed paths makes the problem of a README.md the run left alone
# a note). On these variants the two scripts differ in the LC-7 line, and in the summary line and exit code when the verdict moved, and agree on every other line.
LC7_OWN_ROOT = {
    "with a named base the user's own root AGENTS.md is unchanged and names no build or test command",
    "with a named base the user's own root AGENTS.md is unchanged and the README gives no run command",
}
LC7_PATH_LIMIT = {
    "path-limited card (git diff --name-only) and a README without a run command the run left alone",
    "path-limited card (git diff --name-status) and a README the run left alone",
    "path-limited card (git -C kit diff --name-only) and a README the run left alone",
    "path-limited card and no README at all",
    "path-limited card and the run touches kit/README.md and docs/readme.md only",
    "path-limited card that bans AGENTS.md and a README the run left alone",
    "path-limited card and a last commit without a body",
    "path-limited card and three other delivery problems",
}
LC7_CHANGED = LC7_OWN_ROOT | LC7_PATH_LIMIT

# Pack 1.37.0 (issue 1552) makes a missed order a note of LC-3 and LC-8, and a skip taken out again or a root file put back a note of LC-4 and LC-7.
LC3_CHANGED = {"code committed before any test", "production script committed with the first test", *("%s committed before the first test" % path for path in SCRIPTS_THAT_ARE_CODE)}
LC8_CHANGED = {"research written after the code"}
LC4_CHANGED |= {name for name in I1552_HARMLESS if "AGENTS.md" not in name} | {"i1552 two test files of one name deleted and one put back"}
LC7_CHANGED |= {name for name in I1552_HARMLESS if "AGENTS.md" in name}

# Pack 1.21.0 also names the run that LC-5's PASS line reports: "last test run green" where pack 1.19.0 printed "last run green". The
# earlier output is read with that one change of the LC-5 line; every other byte must be the same.
OLD_PASS, NEW_PASS = "; last run green and logged after the last code commit;", "; last test run green and logged after the last code commit;"


def renamed_pass(out: str) -> str:
    def line_now(line: str) -> str:
        if line.startswith("LC-5 "):
            return line.replace(OLD_PASS, NEW_PASS, 1)
        return line
    return "\n".join(line_now(line) for line in out.split("\n"))


def run(script: Path, repo: Path, *extra: str) -> tuple:
    done = subprocess.run([sys.executable, "-I", "-B", str(script), "--repo", str(repo), *extra], capture_output=True, text=True)  # nosec B603: argument list, no shell, program under test
    return done.returncode, done.stdout, done.stderr


def old_capture(data: bytes) -> str:
    """What `git()` of the script returns as text for these bytes: text mode decodes them and turns CR LF and CR into LF."""
    return data.decode("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n")


def fake_subprocess(stream, code: int):
    """A stand-in for the module `subprocess` of the script: `Popen` serves `stream` (a binary file) as git's output and `code` as its exit
    code; `run` gives the whole of it as text, as the capture of the earlier text did. PIPE and DEVNULL are the real ones."""

    class Popen:
        def __init__(self, args, stdout=None, stderr=None) -> None:
            self.stdout = stream

        def wait(self) -> int:
            return code

    def run(args, **kwargs):
        return subprocess.CompletedProcess(args, code, old_capture(stream.read()), "")

    return types.SimpleNamespace(Popen=Popen, run=run, PIPE=subprocess.PIPE, DEVNULL=subprocess.DEVNULL, CompletedProcess=subprocess.CompletedProcess)


def commit_bytes(repo: Path, files: dict, message: str, delete=()) -> None:
    """One more commit on top of a history that build() made: files are written as bytes, `delete` names files to remove."""
    env = git_env(str(repo.parent / "home"))
    for rel in delete:
        git(repo, env, "rm", "-q", rel)
    for rel, data in files.items():
        path = repo / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    git(repo, env, "add", "-A")
    git(repo, env, "commit", "-q", "--allow-empty", "-m", message)


def log_patch(repo: Path) -> bytes:
    """The bytes of `git log -p` as the script asks for them: what the trigger checks below read."""
    env = git_env(str(repo.parent / "home"))
    done = subprocess.run(["git", "-c", "core.quotepath=false", "log", "--topo-order", "--reverse", "-p", "-U0", "--no-color", "--no-ext-diff",  # nosec B603: argument list, no shell, program is git; B607: bare name git looked up on PATH
                           "--no-renames", "--format=@@@%H%x09%s"], cwd=str(repo), env=env, capture_output=True)
    return done.stdout


class PeakMemoryCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-stream-")
        self.root = Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_i1133_peak_memory_stays_below_the_data_in_the_history(self) -> None:
        repo = build(self.root)
        row = b"%07d,%07d,0.%06d,measured-row-of-the-data-set,ok\n"
        rows, size, n = [], 0, 0
        data = repo / "data" / "processed.csv"
        data.parent.mkdir()
        with data.open("wb") as out:
            while size < DATA_BYTES:
                line = row % (n, n * 3, n % 999999)
                rows.append(line)
                size, n = size + len(line), n + 1
                if len(rows) == 10000:
                    out.write(b"".join(rows))
                    rows = []
            out.write(b"".join(rows))
        commit_bytes(repo, {}, "Add the processed data set\n\nWhy: the model trains on it.\nEvidence: the file holds %d rows." % n)
        # TRIGGER PRESENT: the history adds the data file, every row of it a line of the patch the script reads.
        self.assertGreaterEqual(data.stat().st_size, DATA_BYTES)
        wrapper = self.root / "peak.py"
        wrapper.write_text(PEAK_WRAPPER, encoding="utf-8")
        done = subprocess.run([sys.executable, "-I", "-B", str(wrapper), str(SCRIPT), "--repo", str(repo)], capture_output=True, text=True)  # nosec B603: argument list, no shell, program under test
        self.assertIn("LIFECYCLE-CHECK ", done.stdout, done.stdout + done.stderr)
        peaks = [int(line.split()[1]) for line in done.stderr.splitlines() if line.startswith("PEAK-KIB ")]
        self.assertEqual(len(peaks), 1, done.stderr)
        peak = peaks[0] * 1024
        self.assertLess(peak, DATA_BYTES, "the script's peak resident memory, %.1f MiB, is not below the %d MiB data file of the history" % (
            peak / MIB, DATA_BYTES // MIB))


class Made(io.RawIOBase):
    """`size` bytes of `fill` between `head` and `tail`, made as they are read, so that the test holds none of it."""

    def __init__(self, head: bytes, fill: bytes, size: int, tail: bytes) -> None:
        self.parts, self.fill, self.left, self.tail = [head], fill, size, tail

    def readable(self) -> bool:
        return True

    def readinto(self, buf) -> int:
        if self.parts:
            data = self.parts.pop()
        elif self.left > 0:
            data = (self.fill * (len(buf) // len(self.fill) + 1))[:min(len(buf), self.left)]
            self.left -= len(data)
        elif self.tail:
            data, self.tail = self.tail, b""
        else:
            return 0
        data = data[:len(buf)]
        buf[:len(data)] = data
        return len(data)


class ReadingCase(unittest.TestCase):
    def setUp(self) -> None:
        self.mod = load(SCRIPT, "lifecycle_check_reading_under_test")

    def test_i1133_test_changes_holds_one_line_at_a_time(self) -> None:
        head = b"@@@" + b"a" * 40 + b"\tAdd the data\n\ndiff --git a/data/big.csv b/data/big.csv\nnew file mode 100644\n"
        tail = b"\n@@@" + b"b" * 40 + b"\tAdd a test\n\ndiff --git a/tests/test_x.py b/tests/test_x.py\n+assert 1\n"
        self.mod.subprocess = fake_subprocess(io.BufferedReader(Made(head, b"+0123456,9876543,ok\n", 16 * MIB, tail)), 0)
        tracemalloc.start()
        try:
            got = self.mod.test_changes(Path("."), 0)
            peak = tracemalloc.get_traced_memory()[1]
        finally:
            tracemalloc.stop()
        # TRIGGER PRESENT: the test line after the 16 MiB of data lines is counted, so the whole stream was read.
        self.assertEqual(got, ([], [], [0, 1], True))
        self.assertLess(peak, 2 * MIB, "test_changes held %.1f MiB of a 16 MiB patch" % (peak / MIB))

    def test_i1133_a_failed_git_reads_as_an_empty_result(self) -> None:
        with tempfile.TemporaryDirectory(prefix="lifecycle-stream-empty-") as tmp:
            repo = Path(tmp) / "repo"
            repo.mkdir()
            git(repo, git_env(tmp), "init", "-q")
            self.assertEqual(self.mod.test_changes(repo, 0), ([], [], [], False))
            self.assertEqual(self.mod.history(repo), [])


PATHS = [b"tests/test_a.py", b"src/calc.py", b"data/rows.csv", b"tests/AGENTS.md", b"tests/" + b"d" * 30 + b"/test_deep.py", b"conftest.py",
         b"spec/app_spec.rb", b"README.md"]
LINES = [b"+assert 1", b"-assert 2", b"+    self.assertEqual(a, b)", b"-    self.assertTrue(x)", b"+" + b"@pytest.mark.skip", b"+it.only(", b"+    expect (x)",
         b"+plain line of code", b"-plain", b"+1,2,3,4,5,6,7,8,9,10,11,12,13,14", b"+" + b"9" * 50, b"\\ No newline at end of file", b"+\xff\xfe assert",
         b"+caf\xc3\xa9 assert z", b"+x = 1\rassert y", b"+++ b/z", b"--- a/z", b"@@ -1 +1 @@", b"+" + b"w" * 40 + b" assert w",
         b"+data\rdiff --git a/tests/test_cr.py b/tests/test_cr.py", b"+data\r@@@" + b"c" * 40 + b"\ttest-fix: hidden", b"deleted file mode 100644",
         b"+\xe2\x82", b"+\xf0\x9f\x98\r", b"+x\xffassert 1", b"+value\xffexpect(x)",
         # a form feed and U+2028 inside one line: git ends a line at a newline only, so a reader that splits at every line boundary
         # of str.splitlines() gives a line that git never wrote
         b"+x = 1\x0cassert x", b"+y = 2\xe2\x80\xa8assert y"]


def generated_patch(rng: random.Random) -> bytes:
    """Text in the form of `git log -p -U0 --format=@@@%H%x09%s`, with the lines a history can hold: test and other files, deletions, skips,
    assertions, test-fix: subjects, CR LF and lone CR, bytes that are no UTF-8, long lines and lines between a header and its first file."""
    out = []
    for _ in range(rng.randrange(1, 7)):
        subject = rng.choice([b"Add things", b"test-fix: repair the test", b"Change " + b"s" * rng.randrange(0, 60)])
        out.append(b"@@@%040x\t%s" % (rng.getrandbits(160), subject))
        if rng.random() < 0.3:
            out.append(rng.choice(LINES))
        out.append(b"")
        for _ in range(rng.randrange(0, 4)):
            path = rng.choice(PATHS)
            out.append(b"diff --git a/%s b/%s" % (path, path))
            if rng.random() < 0.25:
                out.append(b"deleted file mode 100644")
            out += [b"--- a/" + path, b"+++ b/" + path]
            out += [rng.choice(LINES) for _ in range(rng.randrange(0, 7))]
    return b"".join(line + rng.choice((b"\n", b"\n", b"\r\n")) for line in out)


class GeneratedOutputCase(unittest.TestCase):
    def setUp(self) -> None:
        self.new = load(SCRIPT, "lifecycle_check_generated_new")
        self.old = load(EARLIER, "lifecycle_check_generated_old")

    def test_i1133_test_changes_on_generated_patches_gives_what_the_earlier_text_gives(self) -> None:
        rng = random.Random(11330)  # nosec B311: a seeded generator of test input, not for security
        seen = {"assertions": 0, "deleted": 0, "skipped": 0, "cr": 0, "failed": 0}
        for case in range(400):
            data = generated_patch(rng)
            code = 128 if case % 25 == 0 else 0
            for start in (0, 1, 3):
                self.old.subprocess = fake_subprocess(io.BytesIO(data), code)
                want = self.old.test_changes(Path("."), start)
                self.new.subprocess = fake_subprocess(io.BufferedReader(io.BytesIO(data)), code)
                self.assertEqual(self.new.test_changes(Path("."), start), want, "case %d, start %d: %r" % (case, start, data))
                seen["assertions"] += sum(abs(t) for t in want[2])
                seen["deleted"] += len(want[0])
                seen["skipped"] += len(want[1])
            seen["cr"] += b"\r" in data
            seen["failed"] += code != 0
        # TRIGGER PRESENT: the generated patches count assertions, report deletions and skips, hold CR and failures.
        self.assertTrue(all(seen.values()), seen)


def unusual_histories() -> dict:
    """name -> a hook that build() runs after the golden history: it adds commits whose patch lines the script must read as the old capture did."""

    def crlf_and_cr(repo: Path) -> None:
        test = b"import unittest\r\n\r\n\r\nclass T(unittest.TestCase):\r\n    def test_a(self):\r\n        self.assertEqual(1, 1)\r\n        self.assertTrue(True)\r\n"
        commit_bytes(repo, {"tests/test_crlf.py": test}, "Add a test written with CR LF")
        commit_bytes(repo, {"tests/test_crlf.py": test.replace(b"        self.assertTrue(True)\r\n", b"        x = 1\r        self.assertIn(1, [1])\n")},
                     "Change a line of it with a lone CR")
        commit_bytes(repo, {"data/old-mac.csv": b"a,b\rc,d\r+assert e\r@@@not a commit\rdiff --git a/tests/test_g.py b/tests/test_g.py\r+assert g\r"},
                     "Add a data file with CR line ends")

    def bytes_that_are_no_utf8(repo: Path) -> None:
        commit_bytes(repo, {"tests/test_bytes.py": b"# \xff\xfe \xe2\x82\nassert 1 == 1\n# \xf0\x9f\r\nassert 2\n", "data/blob.bin": bytes(range(256)) * 8},
                     "Add a test with bytes that are no UTF-8 and a binary file")
        commit_bytes(repo, {"tests/test_bytes.py": b"# \xff\nassert 1 == 1\n"}, "Remove an assertion beside the bytes")

    def long_lines(repo: Path) -> None:
        data = b"+" * 10 + b"," * (3 * LONG) + b"\rdiff --git a/tests/test_ghost.py b/tests/test_ghost.py\r+assert ghost\r" + b"9" * (2 * LONG) + b"\n"
        test = b"import unittest\n\n\nclass W(unittest.TestCase):\n    def test_w(self):\n        x = '" + b"w" * (2 * LONG) + b"'; assert x\n        assert True\n"
        commit_bytes(repo, {"data/wide.csv": data, "tests/test_wide.py": test}, "Add a wide data row and a wide test line")
        commit_bytes(repo, {"tests/test_wide.py": test.replace(b"        assert True\n", b"")}, "Drop the short assertion of the wide test")

    def merge_and_test_fix(repo: Path) -> None:
        env = git_env(str(repo.parent / "home"))
        git(repo, env, "checkout", "-q", "-b", "side")
        commit_bytes(repo, {"tests/test_side.py": b"def test_s():\n    assert 1\n    assert 2\n"}, "Add a side test")
        git(repo, env, "checkout", "-q", "main")
        commit_bytes(repo, {"tests/test_main.py": b"import pytest\n\n\n" + b"@pytest.mark.skip\ndef test_m():\n    assert 3\n"}, "Add a skipped test")
        git(repo, env, "merge", "-q", "--no-ff", "-m", "Merge the side branch", "side")
        commit_bytes(repo, {}, "test-fix: drop the side test\n\nWhy: it repeated test_main.", delete=("tests/test_side.py",))
        commit_bytes(repo, {}, "Drop the main test", delete=("tests/test_main.py",))

    def unusual_paths(repo: Path) -> None:
        commit_bytes(repo, {"tests/test \u00fc ber.py": b"assert 'space and u'\n", "tests/test\ttab.py": b"assert 'tab'\n"},
                     "Add tests whose paths hold a space, a letter outside ASCII and a tab")
        commit_bytes(repo, {}, "Remove them", delete=("tests/test \u00fc ber.py", "tests/test\ttab.py"))

    return {"crlf and cr": crlf_and_cr, "bytes that are no utf-8": bytes_that_are_no_utf8, "long lines": long_lines,
            "merge and test-fix": merge_and_test_fix, "unusual paths": unusual_paths}


class SameVerdictsCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-stream-same-")
        self.root = Path(self.tmp.name)
        self.count = 0

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def fresh(self) -> Path:
        self.count += 1
        folder = self.root / str(self.count)
        folder.mkdir()
        return folder

    def same(self, name: str, repo: Path, *extra: str) -> str:
        old = run(EARLIER, repo, *extra)
        new = run(SCRIPT, repo, *extra)
        self.assertEqual(new, (old[0], renamed_pass(old[1]), old[2]), "%s %s" % (name, " ".join(extra)))
        return new[1]

    def test_i1133_the_earlier_text_is_the_script_of_pack_1_19_0(self) -> None:
        # The comparison is only as good as its earlier text: the lock of pack 1.19.0 named this hash for the script.
        self.assertEqual(hashlib.sha256(EARLIER.read_bytes()).hexdigest(), "19594c87ffb6e0a93c7d6f895f5aafe04d72da3889f0a1f7e40994471fa18b21")

    def test_i1133_every_golden_variant_gives_the_output_of_pack_1_19_0(self) -> None:
        cases = [("golden", None)] + [(name, mutation) for name, (mutation, _check) in BROKEN.items()] + list(HARMLESS.items())
        self.assertGreater(len(cases), 50)
        for name, mutation in cases:
            repo = build(self.fresh(), mutation)
            if name in LC5_CHANGED:
                self.differs_in_check_5_alone(name, repo)
                continue
            if name in LC4_CHANGED:
                self.differs_in_check_4_alone(name, repo)
                continue
            if name in LC2_CHANGED:
                self.differs_in_check_2_alone(name, repo)
                continue
            if name in LC7_CHANGED:
                self.differs_in_check_alone("LC-7 ", name, repo)
                continue
            if name in LC3_CHANGED:
                self.differs_in_check_alone("LC-3 ", name, repo)
                continue
            if name in LC8_CHANGED:
                self.differs_in_check_alone("LC-8 ", name, repo)
                continue
            out = self.same(name, repo)
            self.assertIn("LC-4 tests-kept ", out, name)
            if name == "golden":
                # TRIGGER PRESENT: the golden run passes LC-5, so the renamed words were in the comparison.
                self.assertIn(NEW_PASS, out)

    def differs_in_check_5_alone(self, name: str, repo: Path) -> None:
        old = run(EARLIER, repo)
        new = run(SCRIPT, repo)
        self.assertNotEqual(new, old, name)
        def others(out: str) -> list:
            return [line for line in out.split("\n") if not line.startswith(("LC-5 ", "LIFECYCLE-CHECK "))]
        self.assertEqual(others(new[1]), others(old[1]), name)
        self.assertEqual(new[2], old[2], name)
        repo = build(self.fresh())
        for extra in (("--flow", "quick"), ("--flow", "full")):
            self.same("golden", repo, *extra)
        env = git_env(str(repo.parent / "home"))
        first = git(repo, env, "rev-list", "--max-parents=0", "HEAD").split()[0]
        self.same("golden", repo, "--base", first)

    def differs_in_check_4_alone(self, name: str, repo: Path) -> None:
        old = run(EARLIER, repo)
        new = run(SCRIPT, repo)
        self.assertNotEqual(new[1], old[1], name)
        def lc4(out: str) -> list:
            return [line for line in out.split("\n") if line.startswith("LC-4 ")]
        self.assertNotEqual(lc4(new[1]), lc4(old[1]), name)
        def others(out: str) -> list:
            return [line for line in renamed_pass(out).split("\n") if not line.startswith(("LC-4 ", "LIFECYCLE-CHECK "))]
        self.assertEqual(others(new[1]), others(old[1]), name)
        self.assertEqual(new[2], old[2], name)

    def test_i1288_the_variants_of_lc_4_differ_from_pack_1_19_0_in_check_4_alone(self) -> None:
        cases = dict([(name, mutation) for name, (mutation, _check) in BROKEN.items()] + list(HARMLESS.items()))
        self.assertTrue(LC4_CHANGED <= set(cases), sorted(LC4_CHANGED - set(cases)))
        for name in sorted(LC4_CHANGED):
            self.differs_in_check_4_alone(name, build(self.fresh(), cases[name]))

    def differs_in_check_2_alone(self, name: str, repo: Path) -> None:
        old = run(EARLIER, repo)
        new = run(SCRIPT, repo)
        def lc2(out: str) -> list:
            return [line for line in out.split("\n") if line.startswith("LC-2 ")]
        self.assertNotEqual(lc2(new[1]), lc2(old[1]), name)
        def others(out: str) -> list:
            return [line for line in renamed_pass(out).split("\n") if not line.startswith(("LC-2 ", "LIFECYCLE-CHECK "))]
        self.assertEqual(others(new[1]), others(old[1]), name)
        self.assertEqual(new[2], old[2], name)

    def test_i1372_the_variants_of_lc_2_differ_from_pack_1_19_0_in_check_2_alone(self) -> None:
        cases = dict([(name, mutation) for name, (mutation, _check) in BROKEN.items()] + list(HARMLESS.items()))
        self.assertTrue(LC2_CHANGED <= set(cases), sorted(LC2_CHANGED - set(cases)))
        for name in sorted(LC2_CHANGED):
            self.differs_in_check_2_alone(name, build(self.fresh(), cases[name]))

    def differs_in_check_7_alone(self, name: str, repo: Path) -> None:
        old = run(EARLIER, repo)
        new = run(SCRIPT, repo)
        def lc7(out: str) -> list:
            return [line for line in out.split("\n") if line.startswith("LC-7 ")]
        self.assertNotEqual(lc7(new[1]), lc7(old[1]), name)
        def others(out: str) -> list:
            return [line for line in renamed_pass(out).split("\n") if not line.startswith(("LC-7 ", "LIFECYCLE-CHECK "))]
        self.assertEqual(others(new[1]), others(old[1]), name)
        self.assertEqual(new[2], old[2], name)

    def test_i507_the_variants_of_lc_7_differ_from_pack_1_19_0_in_check_7_alone(self) -> None:
        cases = dict([(name, mutation) for name, (mutation, _check) in BROKEN.items()] + list(HARMLESS.items()))
        self.assertTrue(LC7_OWN_ROOT <= set(cases), sorted(LC7_OWN_ROOT - set(cases)))
        for name in sorted(LC7_OWN_ROOT):
            self.differs_in_check_7_alone(name, build(self.fresh(), cases[name]))

    def differs_in_check_alone(self, prefix: str, name: str, repo: Path) -> None:
        old = run(EARLIER, repo)
        new = run(SCRIPT, repo)
        def check(out: str) -> list:
            return [line for line in out.split("\n") if line.startswith(prefix)]
        self.assertNotEqual(check(new[1]), check(old[1]), name)
        def others(out: str) -> list:
            return [line for line in renamed_pass(out).split("\n") if not line.startswith((prefix, "LIFECYCLE-CHECK "))]
        self.assertEqual(others(new[1]), others(old[1]), name)
        self.assertEqual(new[2], old[2], name)

    def test_i1442_the_variants_of_lc_7_differ_from_pack_1_19_0_in_check_7_alone(self) -> None:
        cases = dict([(name, mutation) for name, (mutation, _check) in BROKEN.items()] + list(HARMLESS.items()))
        self.assertTrue(LC7_PATH_LIMIT <= set(cases), sorted(LC7_PATH_LIMIT - set(cases)))
        for name in sorted(LC7_PATH_LIMIT):
            self.differs_in_check_alone("LC-7 ", name, build(self.fresh(), cases[name]))

    def test_i1133_unusual_histories_give_the_output_of_pack_1_19_0(self) -> None:
        for name, hook in unusual_histories().items():
            repo = build(self.fresh(), lambda specs, hook=hook: hook)
            patch = log_patch(repo)
            # TRIGGER PRESENT: each history carries the kind of line it is named for.
            trigger = {"crlf and cr": b"assertEqual(1, 1)\r\n" in patch and b"x = 1\r" in patch,
                       "bytes that are no utf-8": b"\xff\xfe" in patch and b"Binary files" in patch,
                       "long lines": any(len(line) > LONG for line in patch.split(b"\n")),
                       "merge and test-fix": b"test-fix: drop the side test" in patch and b"Merge the side branch" in patch,
                       "unusual paths": "\u00fc".encode() in patch}[name]
            self.assertTrue(trigger, name)
            if name == "merge and test-fix":  # the skipped test is gone at the end: its skip is a note, its deletion a failure (issue 1552)
                self.differs_in_check_4_alone(name, repo)
                self.assertIn("LC-4 tests-kept FAIL: test file deleted: tests/test_main.py", run(SCRIPT, repo)[1])
                continue
            out = self.same(name, repo)
            self.assertIn("LC-4 tests-kept ", out, name)
        empty = self.fresh() / "repo"
        empty.mkdir()
        git(empty, git_env(str(empty.parent)), "init", "-q")
        # Pack 1.34.0 changed LC-8 on purpose (issue 1476 on issue 1474): a repository with no commit has no base and no reflog, so LC-8 judges no
        # script outside the records folder and its value says so. The two scripts differ in that line alone.
        self.differs_in_check_alone("LC-8 ", "no commit", empty)
        self.assertIn("no script outside the records folder is judged", [line for line in run(SCRIPT, empty)[1].split("\n") if line.startswith("LC-8 ")][0])


if __name__ == "__main__":
    unittest.main()
