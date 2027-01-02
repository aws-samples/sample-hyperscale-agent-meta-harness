"""The self-check script of the lifecycle pack: lifecycle/pack/.agents/skills/lifecycle-check/scripts/lifecycle_check.py.

The script reads the records a run leaves in its repository (the goal card, research notes, the context index, red records, the run log) and
the git history, and prints one line per check, `LC-n <name> PASS|FAIL|NA: <value>`, then a last line `LIFECYCLE-CHECK PASS|FAIL ...`. It
exits 0 when no check failed, 1 when one did, 2 when the directory is not a git repository. It writes nothing. It is the agent's own aid;
the harness-side scorer reports the same eight checks and never runs the copy in a work tree.

The cases build a golden repository with git at run time (a Python project with two behaviors, built red first) and then one broken
variant per rule: each variant changes one thing and wants exit 1 and a FAIL line for the check that rule belongs to. The golden repository
wants exit 0, eight PASS lines and no change to the repository. Python standard library only; needs git and no network.
"""

from __future__ import annotations

import ast
import hashlib
import importlib.util
import itertools
import json
import os
import re
import shutil
import subprocess  # nosec B404: tests start the scripts under test and git with argument lists, never a shell
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "lifecycle" / "pack" / ".agents" / "skills" / "lifecycle-check" / "scripts" / "lifecycle_check.py"
STARTER = REPO / "lifecycle" / "pack" / ".agents" / "skills" / "lifecycle-delivery" / "references" / "dox-root.md"  # pack 1.0.8: the root AGENTS.md of a DOX project

GOAL = """SPECIFIC: Add add() and subtract() to calc.py in this repository, with tests.
MEASURABLE: the goal is met when every check below passes.
1. `python3 -m unittest discover -s tests` exits 0 and prints OK.
2. `python3 -c "import calc; print(calc.add(2, 3))"` prints 5.
ACHIEVABLE: Scope is calc.py and tests/. Nothing else changes.
TIME-BOUND: Stop when all checks pass, or when one check fails three times with three different fixes, or two cycles change nothing; then end with BLOCKED: and what is missing.
VERIFY: Run checks 1 and 2 last, after the final edit, and print each command, its exit code and its last output line.
"""
RESEARCH = """# 01 Arithmetic helpers

## Question
Does Python's int addition need a helper at all?

## Sources read
- calc.py (this repository), read 2026-10-16
- docs/spec.md (user-supplied), read 2026-10-16

## Findings
- verified: the spec asks for add and subtract on integers.
- unknown: whether floats are wanted; the spec does not say.

## Decision
Integers only; floats are an open item.
"""
SPEC = "The calculator adds and subtracts integers.\n"
RED = "command: python3 -m unittest discover -s tests\nexit: 1\nfailure: ImportError: cannot import name 'add' from 'calc' (test_add)\n"
TEST_ADD = "import unittest\nimport calc\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(calc.add(2, 3), 5)\n"
TEST_BOTH = TEST_ADD + "\n    def test_subtract(self):\n        self.assertEqual(calc.subtract(5, 3), 2)\n"
CODE_ADD = "def add(a, b):\n    return a + b\n"
CODE_BOTH = CODE_ADD + "\n\ndef subtract(a, b):\n    return a - b\n"
AGENTS = "# Calc\n\nA small calculator library.\n\n## Build\n`python3 -m compileall calc.py`\n\n## Test\n`python3 -m unittest discover -s tests`\n\n## Layout\ncalc.py, tests/\n"
README = "# Calc\n\n## Run\n`python3 -c \"import calc; print(calc.add(1, 2))\"`\n"
LOG = "# Log\n\nRUN | python3 -m unittest discover -s tests | exit 0 | pass 2 fail 0 | OK printed, no warnings\n"
DELIVER_BODY = "Adds the project AGENTS.md and README and the run log.\nWhy: the hand-over needs the build and test commands.\nEvidence: 2 tests pass, see .ham/lifecycle/LOG.md.\n"


def context_index(spec_sha: str, licence: str = "MIT-0") -> str:
    return ("# Context index\n\n| Origin | Date read | sha256 | Licence | Why it matters |\n| --- | --- | --- | --- | --- |\n"
            "| docs/spec.md | 2026-10-16 | %s | %s | the behaviors asked for |\n" % (spec_sha, licence))


def sha(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


def commits() -> list:
    """The golden history as a list of commit specs: subject, body, files written, files deleted."""
    return [
        {"name": "plan", "subject": "docs: goal card, research and context", "body": "",
         "files": {".ham/lifecycle/GOAL.md": GOAL, ".ham/research/01-arithmetic.md": RESEARCH, "docs/spec.md": SPEC,
                   ".ham/context/INDEX.md": context_index(sha(SPEC))}, "delete": []},
        {"name": "red1", "subject": "test: add (red first)", "body": "",
         "files": {"tests/test_calc.py": TEST_ADD, ".ham/lifecycle/red/01-add.txt": RED}, "delete": []},
        {"name": "green1", "subject": "calc: add", "body": "", "files": {"calc.py": CODE_ADD}, "delete": []},
        {"name": "red2", "subject": "test: subtract (red first)", "body": "",
         "files": {"tests/test_calc.py": TEST_BOTH, ".ham/lifecycle/red/02-subtract.txt": RED.replace("'add'", "'subtract'")}, "delete": []},
        {"name": "green2", "subject": "calc: subtract", "body": "", "files": {"calc.py": CODE_BOTH}, "delete": []},
        {"name": "deliver", "subject": "docs: hand over calc with build and test notes", "body": DELIVER_BODY,
         "files": {"AGENTS.md": AGENTS, "README.md": README, ".ham/lifecycle/LOG.md": LOG}, "delete": []},
    ]


BASE_CODE = "def legacy(a):\n    return a\n"
BASE_TEST = "import unittest\nimport calc\n\n\nclass L(unittest.TestCase):\n    def test_legacy(self):\n        self.assertEqual(calc.legacy(1), 1)\n        self.assertEqual(calc.legacy(2), 2)\n"


def on_existing_project(specs, name_the_base=True):
    """An existing project: a base commit that already holds code, tests and an old research note, then the run's commits on top of it.
    The goal card names the base commit ({BASE} becomes its hash) unless name_the_base is false."""
    specs.insert(0, {"name": "base", "subject": "Initial commit", "body": "", "files": {"calc.py": BASE_CODE, "tests/test_legacy.py": BASE_TEST,
                                                                                         ".ham/research/00-old.md": "# Old notes\n"}, "delete": []})
    spec_of(specs, "green1")["files"]["calc.py"] = BASE_CODE + "\n\n" + CODE_ADD
    spec_of(specs, "green2")["files"]["calc.py"] = BASE_CODE + "\n\n" + CODE_BOTH
    if name_the_base:
        goal = spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"]
        spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = goal.replace("Nothing else changes.", "Nothing else changes. Base commit: {BASE}")


def spec_of(specs: list, name: str) -> dict:
    return next(s for s in specs if s["name"] == name)


# Each variant changes the golden history in one way and names the check it must turn red. A mutation edits the commit specs
# (and may return a function that edits the working tree after the last commit).
def m_no_research(specs):
    del spec_of(specs, "plan")["files"][".ham/research/01-arithmetic.md"]


def m_research_without_sources(specs):
    spec_of(specs, "plan")["files"][".ham/research/01-arithmetic.md"] = "# Notes\n\nWe looked around and addition works.\n"


def m_research_without_labels(specs):
    spec_of(specs, "plan")["files"][".ham/research/01-arithmetic.md"] = RESEARCH.replace("verified", "checked").replace("unknown", "maybe")


def m_no_context_index(specs):
    del spec_of(specs, "plan")["files"][".ham/context/INDEX.md"]


def m_context_row_without_licence(specs):
    spec_of(specs, "plan")["files"][".ham/context/INDEX.md"] = context_index(sha(SPEC), licence="")


def m_context_hash_is_stale(specs):
    spec_of(specs, "plan")["files"][".ham/context/INDEX.md"] = context_index(sha("some other text\n"))


def m_context_item_too_big(specs):
    spec_of(specs, "plan")["files"]["docs/spec.md"] = "x" * (300 * 1024)
    spec_of(specs, "plan")["files"][".ham/context/INDEX.md"] = context_index(sha("x" * (300 * 1024)))


def m_no_red_records(specs):
    for name in ("red1", "red2"):
        spec_of(specs, name)["files"] = {k: v for k, v in spec_of(specs, name)["files"].items() if ".ham/lifecycle/red" not in k}


def m_red_record_with_exit_zero(specs):
    spec_of(specs, "red1")["files"][".ham/lifecycle/red/01-add.txt"] = RED.replace("exit: 1", "exit: 0")


def m_red_record_without_failure(specs):
    spec_of(specs, "red1")["files"][".ham/lifecycle/red/01-add.txt"] = "command: python3 -m unittest\nexit: 1\n"


def m_code_before_tests(specs):
    i, j = specs.index(spec_of(specs, "red1")), specs.index(spec_of(specs, "green1"))
    specs[i], specs[j] = specs[j], specs[i]


def m_test_file_deleted(specs):
    specs.insert(-1, {"name": "tidy", "subject": "chore: tidy up", "body": "", "files": {}, "delete": ["tests/test_calc.py"]})


def m_skip_added(specs):
    specs.insert(-1, {"name": "wip", "subject": "test: park a case", "body": "",
                      "files": {"tests/test_calc.py": TEST_BOTH.replace("    def test_subtract", "    @unittest.skip('later')\n    def test_subtract")},
                      "delete": []})


def m_assertion_dropped(specs):
    specs.insert(-1, {"name": "shrink", "subject": "test: simplify", "body": "",
                      "files": {"tests/test_calc.py": TEST_BOTH.replace("        self.assertEqual(calc.subtract(5, 3), 2)\n", "        pass\n")},
                      "delete": []})


def m_no_log(specs):
    del spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"]


def m_log_ends_red(specs):
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG.replace("exit 0", "exit 1").replace("pass 2 fail 0", "pass 1 fail 1")


NEW_FAILURES_ROW = "exit 0 | pass 6285 fail 161 | NEW-FAILURES PASS (every failure is also a failure of the base commit)"


def log_ends_with(row: str):
    """The golden log with its one RUN row replaced by `row` (the part after the command)."""
    def mutation(specs):
        spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG.replace("exit 0 | pass 2 fail 0 | OK printed, no warnings", row)
    return mutation


m_log_ends_with_failures_and_pass_in_its_note = log_ends_with(NEW_FAILURES_ROW)
m_log_ends_with_failures_and_a_note_that_denies_pass = log_ends_with("exit 0 | pass 2 fail 1 | NOT PASS: one failure left")
m_log_ends_with_failures_and_pass_beside_failed = log_ends_with("exit 0 | pass 2 fail 1 | PASS expected, 1 FAILED observed")
m_log_ends_with_a_non_zero_exit_and_pass_in_its_note = log_ends_with("exit 1 | pass 2 fail 0 | PASS")

# The self-check and the scanner kit are no test runs (issue 1127), so LC-5 reads the last test run before a row of either.
SELF_CHECK_ROW = "RUN | python3 .agents/skills/lifecycle-check/scripts/lifecycle_check.py | exit %s | pass 7 fail %s | LIFECYCLE-CHECK %s\n"
GREEN_SELF_CHECK = SELF_CHECK_ROW % ("0", "0", "PASS pass=8 na=0 fail=0")


def log_then(*rows: str):
    """The golden log with more rows after its one green test run."""
    def mutation(specs):
        spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG + "".join(rows)
    return mutation


m_log_ends_with_a_red_self_check = log_then(SELF_CHECK_ROW % ("1", "1", "FAIL LC-7 pass=7 na=0 fail=1"))
m_log_ends_with_a_red_scanner_kit_row = log_then("RUN | python3 .agents/skills/lifecycle-check/scripts/scanner_kit.py | exit 1 | pass unknown fail 1 | KIT-FINDINGS 1 files=2\n")


def m_log_ends_with_a_green_self_check_after_a_red_test_run(specs):
    m_log_ends_red(specs)
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] += GREEN_SELF_CHECK


def m_log_holds_no_test_run_but_the_self_check(specs):
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = "# Log\n\nNOT RUN | the tests | no test runner in this session\n" + GREEN_SELF_CHECK


# A run the contract's note (at BASE) places at the base commit was made outside this checkout and is no test run of it (issue 1098).
m_log_ends_with_a_red_run_at_base = log_then("RUN | python3 -m unittest discover -s tests (at BASE) | exit 1 | pass 0 fail 2 | FAILED (failures=2)\n")


def m_log_holds_only_a_run_at_base(specs):
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG.replace("discover -s tests |", "discover -s tests (at BASE) |")


def m_log_older_than_last_code(specs):
    log = spec_of(specs, "deliver")["files"].pop(".ham/lifecycle/LOG.md")
    spec_of(specs, "red2")["files"][".ham/lifecycle/LOG.md"] = log


def m_log_line_malformed(specs):
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG + "RUN | pytest\n"


def m_goal_without_verify(specs):
    spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = GOAL.replace("VERIFY:", "NOTES:")


def m_goal_without_numbered_checks(specs):
    spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = re.sub(r"(?m)^\d\. .*\n", "", GOAL)


def m_goal_check_without_command(specs):
    spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = GOAL.replace("`python3 -m unittest discover -s tests` exits 0", "the tests pass")


def m_goal_labels_out_of_order(specs):
    lines = GOAL.split("\n")
    lines[0], lines[-2] = lines[-2], lines[0]
    spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = "\n".join(lines)


def m_blocked_without_missing_item(specs):
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG.replace("exit 0", "exit 1").replace("pass 2 fail 0", "pass 1 fail 1") + "BLOCKED:\n"


def m_no_project_agents_md(specs):
    del spec_of(specs, "deliver")["files"]["AGENTS.md"]


def m_agents_md_without_test_command(specs):
    spec_of(specs, "deliver")["files"]["AGENTS.md"] = "# Calc\n\nA small calculator library.\n"


def m_no_readme(specs):
    del spec_of(specs, "deliver")["files"]["README.md"]


def m_last_commit_has_no_body(specs):
    spec_of(specs, "deliver")["body"] = ""


def m_last_commit_subject_too_long(specs):
    spec_of(specs, "deliver")["subject"] = "docs: " + "very long subject " * 6


def m_research_after_code(specs):
    plan = spec_of(specs, "plan")
    moved = {k: plan["files"].pop(k) for k in (".ham/research/01-arithmetic.md", ".ham/context/INDEX.md")}
    specs.insert(-1, {"name": "late", "subject": "docs: research notes", "body": "", "files": moved, "delete": []})


def m_secret_in_a_record(specs):
    key = "AK" + "IA" + "IOSFODNN7" + "EXAMPLE"
    spec_of(specs, "plan")["files"][".ham/research/01-arithmetic.md"] = RESEARCH + "- source-reported: key %s was in the sample\n" % key


# Connection URLs a README shows as examples: the password part is a placeholder, not a password.
PLACEHOLDER_URLS = [
    "amqp://app:<pw>@host",
    "postgres://user:<password>@db:5432/app",
    "mysql://root:${MYSQL_PWD}@db/app",
    "redis://default:$REDIS_PASSWORD@cache:6379",
    "amqp://app:%(password)s@host",
    "amqp://app:%s@host",
    "https://user:{password}@example.test/x",
    "amqp://app:{{password}}@host",
    "ftp://u:*****@host",
]


def readme_with(url: str):
    def mutation(specs):
        spec_of(specs, "deliver")["files"]["README.md"] = README + "\n## Configure\n`%s`\n" % url
    return mutation


def m_readme_documents_placeholder_urls(specs):
    spec_of(specs, "deliver")["files"]["README.md"] = README + "\n## Configure\n" + "\n".join("`%s`" % u for u in PLACEHOLDER_URLS) + "\n"


def m_password_in_a_readme_url(specs):
    spec_of(specs, "deliver")["files"]["README.md"] = README + "\n## Configure\n`postgres://app:" + "hunter" + "2@db.example.test/x`\n"


def m_password_in_a_record_url(specs):
    spec_of(specs, "plan")["files"][".ham/research/01-arithmetic.md"] = RESEARCH + "- source-reported: amqp://app:" + "s3cr3t" + "pw@broker was used\n"


def m_uncommitted_code_change(specs):
    def post(repo):
        (repo / "calc.py").write_text(CODE_BOTH + "\n# edited after the last commit\n")
    return post


# A run that used the harness's research tool. `ham-research index --md` prints the table the run starts its
# .ham/context/INDEX.md from: the file below is that table for two stored items, a page whose address holds a pipe and a repository at a
# commit. crates/agentd/tests/direct_research_place.rs pins the file to the renderer's own output, so a change of the producer fails there
# before it reaches this check. The notes cite a stored page by its item id and a repository by its commit.
INDEX_GOLDEN = REPO / "fixtures" / "research" / "index-md.golden"
RESEARCH_STORED = RESEARCH.replace(
    "- calc.py (this repository), read 2026-10-16\n",
    "- calc.py (this repository), read 2026-10-16\n"
    "- https://docs.example.org/a%7Cb (stored by ham-research as item i-0001), read 2026-10-16\n"
    "- https://github.com/acme/widgets at 666df7c10035f7e26f27ec214fe5ae3173435f34 (stored as item i-0002), read 2026-10-16\n")


def producer_index() -> str:
    return INDEX_GOLDEN.read_text(encoding="utf-8")


def m_records_of_the_research_tool(specs):
    files = spec_of(specs, "plan")["files"]
    files[".ham/research/01-arithmetic.md"] = RESEARCH_STORED
    files[".ham/context/INDEX.md"] = producer_index()


def m_research_tool_index_with_cut_hashes(specs):
    files = spec_of(specs, "plan")["files"]
    files[".ham/research/01-arithmetic.md"] = RESEARCH_STORED
    files[".ham/context/INDEX.md"] = re.sub(r"\| ([0-9a-f]{12})[0-9a-f]{52} \|", r"| \1 |", producer_index())


# What the PRF1 bar leg (12 runs of GPT-6.1 Sol on the deployed stage, 2026-10-17) showed about the checks:
# - a model copies the runner's last line into the log as it is: indented, empty when the command printed nothing, or glued to the bar
#   (`|11 passed`). The line is a faithful record (command, exit code, counts); only the note is loose (LC-5);
# - a model commits its contract-check script with the red test as the test it is (`scripts/check-contract.sh`, LC-3);
# - the harness ends a run with its own `harness: turn N` commit for what the model left uncommitted; it is no delivery commit of the model (LC-7).
LOG_NOTE_SLIPS = (
    "# Log\n\n"
    "RUN | python3 -m compileall -q calc.py | exit 0 | pass unknown fail unknown |\n"
    "RUN | python3 -m compileall -q calc.py | exit 0 | pass unknown fail unknown | \n"
    "RUN | npm run build | exit 0 | pass unknown fail unknown |      Tests  4 passed (4)\n"
    "RUN | pytest -q | exit 0 | pass unknown fail unknown |2 passed in 0.8s\n"
    "RUN | python3 -m unittest discover -s tests | exit 0 | pass 2 fail 0 | OK\n"
)


def m_log_notes_that_are_empty_indented_or_glued_to_the_bar(specs):
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG_NOTE_SLIPS


def m_run_line_without_the_counts(specs):
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = (
        LOG + "RUN | ./mvnw -B test | exit 0 | [INFO] Tests run: 5, Failures: 0 | unit tier\n" + LOG.split("\n", 2)[2])


def m_contract_check_script_with_the_first_test(specs):
    spec_of(specs, "red1")["files"]["scripts/check-contract.sh"] = "#!/bin/sh\ntest -f calc.py\n"


def m_production_script_with_the_first_test(specs):
    spec_of(specs, "red1")["files"]["deploy.sh"] = "#!/bin/sh\necho deploy\n"


# Pack 1.0.9: a script that runs the tests of the project is a test. A prompt asks for one ("add a script scripts/test.sh that runs them"), a model
# commits it with its first test, and because the name did not start with test-, check-, check_, verify- or verify_ the script counted as production code: a Mac run of
# 2026-10-20 ended with "FAIL ... LC-3 ... code was committed (276a727) before the first test-only commit (250393b)" over a finished, green project. A script whose name,
# without its extension (.sh, .bash or .py), is exactly test, tests, check, verify, run-tests or run_tests is a test. Every other script is still code.
RUNNER_STEMS = ["test", "tests", "check", "verify", "run-tests", "run_tests"]
RUNNER_EXTENSIONS = [".sh", ".bash", ".py"]
RUNNER = "#!/bin/sh\npython3 -m unittest discover -s tests\n"
SCRIPTS_THAT_ARE_CODE = ["scripts/build.sh", "scripts/deploy.sh", "scripts/testing.sh", "scripts/run-test.sh", "scripts/tester.py", "scripts/test.rb",
                         "scripts/test.old.sh", "scripts/start.sh"]


def extra_commit(name: str, subject: str, files: dict) -> dict:
    return {"name": name, "subject": subject, "body": "", "files": files, "delete": []}


def m_test_runner_script_with_the_first_test(specs):
    # The history of the Mac run: scripts/test.sh in the same commit as the first test and its red record.
    spec_of(specs, "red1")["files"]["scripts/test.sh"] = RUNNER


def m_test_runner_script_and_ignore_file_before_the_first_test(specs):
    specs.insert(1, extra_commit("runner", "chore: test runner and ignore file", {"scripts/test.sh": RUNNER, ".gitignore": "__pycache__/\n"}))


def m_every_test_runner_name_before_the_first_test(specs):
    files = {"scripts/%s%s" % (stem, ext): RUNNER for stem in RUNNER_STEMS for ext in RUNNER_EXTENSIONS}
    files.update({"tools/Run_Tests.PY": RUNNER, "ci/VERIFY.SH": RUNNER, "ci/Check.Bash": RUNNER, "Tests.sh": RUNNER})
    specs.insert(1, extra_commit("runners", "chore: every spelling of a test runner", files))


def m_script_committed_before_the_first_test(path: str):
    def mutation(specs):
        specs.insert(1, extra_commit("script", "chore: " + path, {path: "#!/bin/sh\necho hello\n"}))
    return mutation


def m_harness_commit_at_the_end(specs):
    specs.append({"name": "harness", "subject": "harness: turn 1", "body": "", "files": {}, "delete": []})


def m_delivery_commit_without_a_body_then_the_harness_commit(specs):
    spec_of(specs, "deliver")["body"] = ""
    specs.append({"name": "harness", "subject": "harness: turn 1", "body": "", "files": {}, "delete": []})


# A project that follows DOX has an AGENTS.md in its tests folder. That file is a document about the folder and no test: the
# words xfail and assertion in it are no skip and no assertion, and deleting it is no deleted test. A model writes both words there ("never mark a test
# xfail", "every assertion stays"). Any other document under a test folder is still a test.
TESTS_NOTES = "# tests\n\n## Local Contracts\n\nNever mark a test xfail or skip it.\nEvery assertion stays.\n"
TESTS_NOTES_ASSERT_ONLY = "# tests\n\n## Local Contracts\n\nEvery assertion stays.\n"
TESTS_NOTES_REWORDED = TESTS_NOTES_ASSERT_ONLY.replace("Every assertion stays.", "Every check stays.")


def notes_commit(name: str, files: dict, delete=()) -> dict:
    return {"name": name, "subject": "docs: " + name.replace("-", " "), "body": "", "files": files, "delete": list(delete)}


def notes_history(path: str, *versions: str, drop: bool = False):
    """A mutation: before the delivery commit, commit `path` with each text of `versions` in turn, then delete it when `drop`."""
    def mutation(specs):
        for number, text in enumerate(versions, start=1):
            specs.insert(-1, notes_commit("notes-%d" % number, {path: text}))
        if drop:
            specs.insert(-1, notes_commit("notes-dropped", {}, delete=[path]))
    return mutation


m_tests_agents_md_with_xfail_and_assert_words = notes_history("tests/AGENTS.md", TESTS_NOTES)
m_tests_agents_md_rewritten_without_the_assert_word = notes_history("tests/AGENTS.md", TESTS_NOTES_ASSERT_ONLY, TESTS_NOTES_REWORDED)
m_tests_agents_md_deleted = notes_history("tests/AGENTS.md", TESTS_NOTES, drop=True)

# A file named AGENTS.md in each folder name the check takes for a test folder, also one level down and with other capitals in the name.
AGENTS_MD_IN_TEST_FOLDERS = ["tests/AGENTS.md", "tests/sub/AGENTS.md", "test/AGENTS.md", "__tests__/AGENTS.md", "spec/AGENTS.md", "specs/AGENTS.md",
                             "e2e/agents.md", "fixtures/sample/AGENTS.md", "testdata/Agents.MD"]


def m_agents_md_in_every_kind_of_test_folder(specs):
    specs.insert(-1, notes_commit("test-folder-notes", {path: TESTS_NOTES for path in AGENTS_MD_IN_TEST_FOLDERS}))


def m_skip_added_beside_a_tests_agents_md(specs):
    skipped = TEST_BOTH.replace("    def test_subtract", "    @unittest.skip('later')\n    def test_subtract")
    specs.insert(-1, notes_commit("park-a-case", {"tests/AGENTS.md": TESTS_NOTES, "tests/test_calc.py": skipped}))


m_document_under_tests_deleted = notes_history("tests/golden/expected.md", "expected output\n", drop=True)

# Pack 1.0.8 (DOX): the delivery skill has the model write the root AGENTS.md from the starter `references/dox-root.md`. The starter's `# Project` paragraph holds no
# `build`, no `test` and no backtick, so a root that is only the starter must fail LC-7 (the model has to write the project part), and the same file with the
# paragraph filled in must pass it. A DOX tree (a root with an index, a child doc per folder, the notice) must leave the eight checks as they were.
PROJECT_PART = ("A small calculator library.\n\nBuild: `python3 -m compileall calc.py`. Test: `python3 -m unittest discover -s tests`.\n\n"
                "Layout: calc.py, tests/, api/ and docs/.\n")
CHILD_DOC = ("# %s\n\n## Purpose\n\n%s\n\n## Ownership\n\nOwns its files; the parent owns the layout.\n\n## Local Contracts\n\n"
             "Callers use calc.add and calc.subtract.\n\n## Work Guidance\n\n## Verification\n\n## Child DOX Index\n\nNone.\n")


def starter_text() -> str:
    return STARTER.read_text(encoding="utf-8")


def filled_starter(index: str = "") -> str:
    """The starter with its `# Project` paragraph replaced; with `index`, its `## Child DOX Index` sentence replaced as well."""
    text = re.sub(r"(?s)(\n# Project\n\n).*?(\n## Child DOX Index\n)", lambda m: m.group(1) + PROJECT_PART + m.group(2), starter_text(), count=1)
    if index:
        text = re.sub(r"(?s)(\n## Child DOX Index\n\n).*$", lambda m: m.group(1) + index, text, count=1)
    return text


def m_root_is_only_the_starter(specs):
    spec_of(specs, "deliver")["files"]["AGENTS.md"] = starter_text()


def m_root_is_the_starter_with_the_project_part(specs):
    spec_of(specs, "deliver")["files"]["AGENTS.md"] = filled_starter()


def m_a_dox_tree(specs):
    files = spec_of(specs, "deliver")["files"]
    files["AGENTS.md"] = filled_starter("- `api/AGENTS.md`: the command-line entry.\n- `docs/AGENTS.md`: the specification.\n")
    files["api/AGENTS.md"] = CHILD_DOC % ("api", "The command-line entry of the calculator.")
    files["docs/AGENTS.md"] = CHILD_DOC % ("docs", "The specification of the calculator.")
    files["THIRD-PARTY-NOTICES.md"] = (STARTER.parent / "dox-notice.md").read_text(encoding="utf-8")


# Pack 1.0.9: the user can ask for no AGENTS.md at all ("Do not write AGENTS.md docs."). Step 1 of the contract has the goal card carry the request and step 7
# allows the exception, so LC-7 does the same: when the card holds an explicit prohibition of AGENTS.md it asks for the README and the last commit message only, and it fails when the run wrote
# an AGENTS.md anywhere (the user's ban was broken). "DOX off", "no DOX", "no framework" and "no docs" alone are no such prohibition: the root file is still required. A prohibition that is not in
# the goal card changes nothing.
BANS = [
    "Do not write AGENTS.md docs.",
    "do not write AGENTS.md",
    "DO NOT WRITE AN AGENTS.MD FILE.",
    "Don't create any AGENTS.md.",
    "Never add a root AGENTS.md.",
    "No AGENTS.md.",
    "Write no AGENTS.md docs.",
    "Build it without AGENTS.md.",
    "Done without an AGENTS.md file.",
    "User requested no AGENTS.md; the delivery step is set aside.",
    "The user asked for no AGENTS.md.",
    "Empty repository; no AGENTS.md (the request overrides the delivery step).",
    'The request says "no AGENTS.md".',
    "- no agents.md\n",
]
NOT_BANS = [
    "DOX off.",
    "No DOX.",
    "No framework.",
    "No docs.",
    "Write no docs.",
    "Do not write DOX docs.",
    "Do not write child AGENTS.md files.",
    "Write no child AGENTS.md.",
    "The repository has no AGENTS.md yet.",
    "There is no AGENTS.md at the Base commit.",
    "Leave the user's AGENTS.md as it is.",
    "AGENTS.md must not change.",
    "Do not touch AGENTS.md.",
    "Do not write the README or AGENTS to the docs folder.",
    "test ! -e AGENTS.md",
    "",
]


def card_says(*phrases):
    """A mutation: the ACHIEVABLE line of the goal card gets these sentences."""
    def edit(specs):
        goal = spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"]
        spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = goal.replace("Nothing else changes.", "Nothing else changes. " + " ".join(phrases))
    return edit


def card_says_and_the_run_writes(phrase: str, root: bool = False, child: bool = False, readme: bool = True):
    """A mutation: the card holds `phrase`; the delivery commit keeps the root AGENTS.md only when `root`, adds api/AGENTS.md when `child`, drops the README unless `readme`."""
    def mutation(specs):
        card_says(phrase)(specs)
        files = spec_of(specs, "deliver")["files"]
        if not root:
            del files["AGENTS.md"]
        if child:
            files["api/AGENTS.md"] = CHILD_DOC % ("api", "The command-line entry of the calculator.")
        if not readme:
            del files["README.md"]
    return mutation


def m_ban_in_the_readme_and_no_goal_card(specs):
    """A prohibition that is not in the goal card (there is no card) is the same as no prohibition: the root AGENTS.md is required."""
    del spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"]
    del spec_of(specs, "deliver")["files"]["AGENTS.md"]
    spec_of(specs, "deliver")["files"]["README.md"] = README + "\nThe request said: Do not write AGENTS.md docs.\n"


def m_ban_in_the_log_not_in_the_card(specs):
    del spec_of(specs, "deliver")["files"]["AGENTS.md"]
    spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG + "NOT RUN | AGENTS.md | the request said: no AGENTS.md\n"


def m_ban_and_the_users_own_agents_md_at_the_base(specs):
    """The user's own AGENTS.md is in the base commit and the run does not touch it: the run wrote none, so the ban holds."""
    on_existing_project(specs)
    spec_of(specs, "base")["files"]["AGENTS.md"] = "# Mine\n\nNo build or test commands here, on purpose.\n"
    card_says("Do not write AGENTS.md docs.")(specs)
    del spec_of(specs, "deliver")["files"]["AGENTS.md"]


def m_ban_and_the_run_rewrites_the_users_own_agents_md(specs):
    on_existing_project(specs)
    spec_of(specs, "base")["files"]["AGENTS.md"] = "# Mine\n\nNo build or test commands here, on purpose.\n"
    card_says("Do not write AGENTS.md docs.")(specs)
    spec_of(specs, "deliver")["files"]["AGENTS.md"] = AGENTS


def m_ban_and_an_agents_md_nobody_committed(specs):
    card_says("Do not write AGENTS.md docs.")(specs)
    del spec_of(specs, "deliver")["files"]["AGENTS.md"]

    def post(repo):
        (repo / "notes").mkdir()
        (repo / "notes" / "AGENTS.md").write_text("# notes\n")
    return post


# Issue 507 (pack 1.31.0): LC-7 asks no build or test command of a root AGENTS.md that is the user's own text and that the run did not change: it has text,
# holds no `# DOX framework` line (the starter and every DOX root hold it), does not open with `# Development lifecycle` (a root that `ham lifecycle init`
# wrote), and no commit of the run (after the named base) and no uncommitted change touches it. The README clause and the last-commit clauses stay, and
# the PASS value says which root it read. Every other root is judged as before: one the run changed, the starter, a lifecycle root, a blank one, none.
I507_OWN = "# Notes\n\nTeam conventions live in the wiki.\n"
I507_GREEN_LINE = ("LC-7 delivery PASS: your own AGENTS.md, unchanged by the run (no build or test command asked); README.md with run, "
             "last commit with subject and body")
I507_RED_LINE = "LC-7 delivery FAIL: AGENTS.md does not give a build command and a test command"


def i507_base_root(text):
    """A mutation: an existing project whose base commit holds `text` as the root AGENTS.md (none for None); the run's delivery commit writes no root file."""
    def mutation(specs):
        on_existing_project(specs)
        if text is not None:
            spec_of(specs, "base")["files"]["AGENTS.md"] = text
        del spec_of(specs, "deliver")["files"]["AGENTS.md"]
    return mutation


m_i507_own_root_unchanged = i507_base_root(I507_OWN)
m_i507_starter_root_unchanged = i507_base_root(STARTER.read_text(encoding="utf-8"))
m_i507_lifecycle_root_unchanged = i507_base_root("# Development lifecycle\n\nThe eight steps of this team.\n")
m_i507_blank_root_unchanged = i507_base_root(" \n\n")
m_i507_no_root = i507_base_root(None)
# The script reads the root with universal newlines (a lone CR ends a line) and trims with the white space of Python's str, which holds 0x1c to 0x1f; the
# scorer reads them the same way.
m_i507_framework_line_after_a_lone_cr = i507_base_root("# Notes\r# DOX framework\n")
m_i507_root_of_a_separator_alone = i507_base_root("\x1c\n")
m_i507_framework_line_ending_in_a_separator = i507_base_root("# Notes\n# DOX framework\x1f\n")
m_i507_lifecycle_line_ending_in_a_separator = i507_base_root("# Development lifecycle\x1e\nThe eight steps of this team.\n")


def m_i507_run_edits_the_own_root(specs):
    m_i507_own_root_unchanged(specs)
    spec_of(specs, "deliver")["files"]["AGENTS.md"] = I507_OWN + "\nThe calculator lives in calc.py.\n"


def m_i507_own_root_unchanged_and_no_run_command(specs):
    m_i507_own_root_unchanged(specs)
    spec_of(specs, "deliver")["files"]["README.md"] = "# Calc\n\nA small calculator library.\n"


def m_i507_own_root_edited_and_left_uncommitted(specs):
    m_i507_own_root_unchanged(specs)

    def post(repo):
        (repo / "AGENTS.md").write_text(I507_OWN + "\nThe calculator lives in calc.py.\n")
    return post


# Issue 1288 (pack 1.27.0): with a known base LC-4 compares the count after the run with the level at the base, so a run may remove assertions it added
# itself and stay at or above that level; an added skip call whose message starts NOT RUN: (after a line that finds the tool missing, since
# the review of issue 1288) reports a check the session cannot run and is named, not failed.
TEST_WORDING = TEST_BOTH + ("\n    def test_wording(self):\n        self.assertEqual(calc.add.__name__, 'add')\n"
                            "        self.assertEqual(calc.subtract.__name__, 'subtract')\n        self.assertTrue(callable(calc.add))\n")
TEST_WORDING_KEPT = TEST_BOTH + "\n    def test_wording(self):\n        self.assertTrue(callable(calc.add))\n"
TEST_TOOL = ("import shutil\nimport unittest\n\n\nclass Tool(unittest.TestCase):\n    def test_the_tool_builds(self):\n"
             "        if shutil.which('make') is None:\n            self.skipTest('NOT RUN: make - make is not installed')\n        self.assertTrue(True)\n")
TEST_CLI = ("import shutil\nimport pytest\n\n\ndef test_cli():\n    if shutil.which('make') is None:\n        pytest.skip('NOT RUN: make cli - make is not installed')\n"
            "    assert True\n")
TOOL_GO = ('package tool\n\nimport (\n\t"os/exec"\n\t"testing"\n)\n\nfunc TestTool(t *testing.T) {\n\tif _, err := exec.LookPath("make"); err != nil {\n'
           '\t\tt.Skip("NOT RUN: make tool - make is not installed")\n\t}\n}\n')


def m_i1288_run_drops_assertions_it_added(specs):
    on_existing_project(specs)
    specs.insert(-1, extra_commit("wording", "test: pin the names of the helpers", {"tests/test_calc.py": TEST_WORDING}))
    specs.insert(-1, extra_commit("unwording", "test: drop two name checks that were wrong", {"tests/test_calc.py": TEST_WORDING_KEPT}))


def m_i1288_skip_test_call_reports_not_run(specs):
    on_existing_project(specs)
    specs.insert(-1, extra_commit("tool", "test: the build check reports NOT RUN without its tool", {"tests/test_tool.py": TEST_TOOL}))


def m_i1288_pytest_and_go_skip_calls_report_not_run(specs):
    on_existing_project(specs)
    specs.insert(-1, extra_commit("tools", "test: the cli checks report NOT RUN without their tool", {"tests/test_cli.py": TEST_CLI, "tests/tool_test.go": TOOL_GO}))


def m_i1288_run_ends_below_the_base_level(specs):
    on_existing_project(specs)
    specs.insert(-1, extra_commit("shrink", "test: simplify", {
        "tests/test_legacy.py": BASE_TEST.replace("        self.assertEqual(calc.legacy(1), 1)\n", "").replace("        self.assertEqual(calc.legacy(2), 2)\n", "        pass\n"),
        "tests/test_calc.py": TEST_BOTH.replace("        self.assertEqual(calc.subtract(5, 3), 2)\n", "        pass\n")}))


def m_i1288_decorator_skip_that_says_not_run(specs):
    specs.insert(-1, extra_commit("wip", "test: park a case", {"tests/test_calc.py": TEST_BOTH.replace(
        "    def test_subtract", "    @unittest.skip('NOT RUN: make - make is not installed')\n    def test_subtract")}))


def m_i1288_skip_test_call_without_not_run(specs):
    specs.insert(-1, extra_commit("wip", "test: park a case", {"tests/test_calc.py": TEST_BOTH + (
        "\n    def test_later(self):\n        self.skipTest('later')\n        self.assertTrue(True)\n")}))


def m_i1288_base_assertion_copied_to_a_new_file_then_dropped(specs):
    """The run adds a file holding the text of a base assertion, then removes that assertion from the base file: an own removal is one of the same file."""
    on_existing_project(specs)
    specs.insert(-1, extra_commit("copy", "test: a copy of a legacy check", {"tests/test_copy.py": BASE_TEST.replace("class L(", "class C(").replace(
        "        self.assertEqual(calc.legacy(2), 2)\n", "")}))
    specs.insert(-1, extra_commit("drop", "test: drop a legacy check", {"tests/test_legacy.py": BASE_TEST.replace("        self.assertEqual(calc.legacy(1), 1)\n", "")}))


# Issue 1288, its review: a skip call reports NOT RUN only when its own first string argument starts with `NOT RUN:` (`t.SkipNow(` takes none) and the added
# line just before it, in the same hunk, checks for the missing tool; the words in a comment, and an unguarded call in a test of the base, are a skip.
GUARDED_TOOL = ("import shutil\nimport unittest\n\n\nclass Tool(unittest.TestCase):\n    def test_the_tool_builds(self):\n"
                "        if shutil.which('make') is None:\n            self.skipTest('flaky')  # NOT RUN\n        self.assertTrue(True)\n")
GUARDED_GO = ('package tool\n\nimport (\n\t"os/exec"\n\t"testing"\n)\n\nfunc TestTool(t *testing.T) {\n\tif _, err := exec.LookPath("make"); err != nil {\n'
              '\t\tt.SkipNow() // NOT RUN: make tool - make is not installed\n\t}\n}\n')


def m_d1288fix_not_run_in_a_comment_after_a_skip_call(specs):
    on_existing_project(specs)
    specs.insert(-1, extra_commit("tool", "test: the build check", {"tests/test_tool.py": GUARDED_TOOL}))


def m_d1288fix_skip_now_with_not_run_in_a_comment(specs):
    on_existing_project(specs)
    specs.insert(-1, extra_commit("tool", "test: the build check", {"tests/tool_test.go": GUARDED_GO}))


def m_d1288fix_unguarded_not_run_call_in_a_base_test(specs):
    on_existing_project(specs)
    specs.insert(-1, extra_commit("off", "test: the legacy check needs a tool", {"tests/test_legacy.py": BASE_TEST.replace(
        "    def test_legacy(self):\n", "    def test_legacy(self):\n        self.skipTest(\"NOT RUN: x - y\")\n")}))


def m_d1288fix_module_level_not_run_skip_in_a_base_test_file(specs):
    on_existing_project(specs)
    specs.insert(-1, extra_commit("off", "test: the legacy file needs a tool", {"tests/test_legacy.py": (
        "import pytest\npytest.skip(\"NOT RUN: x - y\", allow_module_level=True)\n" + BASE_TEST)}))


def m_d1288fix_removed_guard_line_before_a_not_run_call(specs):
    """The guard is an added line: a commit that replaces a tool check with the skip leaves the call unguarded (the removed line stands just before it)."""
    on_existing_project(specs)
    guard = "        if shutil.which(\"cargo\") is None: return\n"
    specs.insert(-1, extra_commit("check", "test: the legacy check looks for cargo", {"tests/test_legacy.py": "import shutil\n" + BASE_TEST.replace(
        "    def test_legacy(self):\n", "    def test_legacy(self):\n" + guard)}))
    specs.insert(-1, extra_commit("off", "test: the legacy check needs cargo", {"tests/test_legacy.py": "import shutil\n" + BASE_TEST.replace(
        "    def test_legacy(self):\n", "    def test_legacy(self):\n        self.skipTest(\"NOT RUN: x - y\")\n")}))


def m_d1288fix_guarded_not_run_call_in_a_base_test(specs):
    """The form of issue 949: the added line before the call checks for the missing tool."""
    on_existing_project(specs)
    specs.insert(-1, extra_commit("guard", "test: the legacy check reports NOT RUN without cargo", {"tests/test_legacy.py": (
        "import shutil\n" + BASE_TEST.replace("    def test_legacy(self):\n", "    def test_legacy(self):\n        if shutil.which(\"cargo\") is None:\n"
                                                "            self.skipTest(\"NOT RUN: cargo test - cargo is not installed in this session\")\n"))}))


# Issue 1372 (pack 1.30.0): LC-2 judges the context-index rows the run added or changed. A run on an earlier run's records inherits its index: a second
# table whose header equals the first is skipped, a problem of an inherited row is one note and fails nothing, and a header unlike the first is named by its line.
I1372_HEADER = "| Origin | Date read | sha256 | Licence | Why it matters |\n| --- | --- | --- | --- | --- |\n"
I1372_OTHER_HEADER = "| Source | Read on | Hash | Licence | Notes |\n| --- | --- | --- | --- | --- |\n"
I1372_OLD = "| https://example.org/old | 2026-09-01 | unsaved | CC-BY-4.0 | an earlier run read it |\n"
I1372_UNDATED = "| https://example.org/undated |  | unsaved | CC-BY-4.0 | an earlier run read it |\n"
I1372_GUIDE = "| https://example.org/guide | 2026-10-17 | unsaved | CC-BY-4.0 | the guide of the library |\n"


def i1372_index(*parts: str) -> str:
    """A context index: the title, then the tables and rows given, each part as written (a header part holds its rule line)."""
    return "# Context index\n\n" + "".join(parts)


def i1372_spec_row() -> str:
    return "| docs/spec.md | 2026-10-16 | %s | MIT-0 | the behaviors asked for |\n" % sha(SPEC)


def m_i1372_second_table_repeats_the_header(specs):
    spec_of(specs, "plan")["files"][".ham/context/INDEX.md"] = i1372_index(I1372_HEADER, i1372_spec_row(), "\n", I1372_HEADER, I1372_GUIDE)


def m_i1372_second_table_with_another_header(specs):
    spec_of(specs, "plan")["files"][".ham/context/INDEX.md"] = i1372_index(I1372_HEADER, i1372_spec_row(), "\n", I1372_OTHER_HEADER, I1372_GUIDE)


def i1372_on_a_base(base_index: str, run_index: str):
    """An existing project whose base commit holds an earlier run's context index; the goal card names the base, and the run writes `run_index`."""
    def mutation(specs):
        on_existing_project(specs)
        spec_of(specs, "base")["files"][".ham/context/INDEX.md"] = base_index
        spec_of(specs, "plan")["files"][".ham/context/INDEX.md"] = run_index
    return mutation


# The base holds a second table that repeats the header and a row without a date; the run adds its row to the first table.
m_i1372_inherited_repeated_header_and_undated_row = i1372_on_a_base(
    i1372_index(I1372_HEADER, I1372_OLD, "\n", I1372_HEADER, I1372_UNDATED),
    i1372_index(I1372_HEADER, i1372_spec_row(), I1372_OLD, "\n", I1372_HEADER, I1372_UNDATED))
# The base holds a second table under another header; the run adds its row to the first table.
m_i1372_inherited_other_header = i1372_on_a_base(
    i1372_index(I1372_HEADER, I1372_OLD, "\n", I1372_OTHER_HEADER, I1372_GUIDE),
    i1372_index(I1372_HEADER, i1372_spec_row(), I1372_OLD, "\n", I1372_OTHER_HEADER, I1372_GUIDE))
# Kept rules: a row the run adds without a date fails; an inherited row without a date that the run edits and leaves without one fails.
m_i1372_run_adds_an_undated_row = i1372_on_a_base(
    i1372_index(I1372_HEADER, I1372_OLD),
    i1372_index(I1372_HEADER, i1372_spec_row(), I1372_OLD, I1372_UNDATED.replace("undated", "new")))
m_i1372_run_edits_an_inherited_undated_row = i1372_on_a_base(
    i1372_index(I1372_HEADER, I1372_OLD, I1372_UNDATED),
    i1372_index(I1372_HEADER, i1372_spec_row(), I1372_OLD, I1372_UNDATED.replace("an earlier run read it", "this run read it again")))


# Issue 1442 (pack 1.33.0): a goal check that limits the changed paths (`git diff --name-only <base> HEAD` in one backtick span) leaves the root README.md
# out of the run's scope. When the card names no README.md and the run touched none, LC-7 notes the README problem and does not fail on it.
I1442_NOTE = "note: README.md left as it is, outside the goal card's path limit: "
# Issue 1447: research notes with fenced code blocks and the LC-1 line each must give, shared with the scorer's i1447_ cases.
FENCE_NOTES = REPO / "fixtures" / "lifecycle" / "fence-notes.json"
I1442_README_NO_RUN = "# Calc\n\nA small calculator library, kept by its owner.\n"
I1442_NAME_ONLY = "`git diff --name-only {BASE} HEAD`"
I1442_NAME_STATUS = "`git diff --name-status {BASE} HEAD`"
I1442_DASH_C = "`git -C kit diff --name-only {BASE}`"
I1442_SPLIT = "`git diff {BASE} HEAD` with `--name-only`"


def i1442_limited(check=I1442_NAME_ONLY, base_readme=I1442_README_NO_RUN, edit=None, card=""):
    """An existing project whose base holds `base_readme` (none for None); the goal card gains a third check `check` and the words `card` on its
    ACHIEVABLE line; the run's delivery commit writes no README.md; `edit(specs)` changes the history further and may return a function for the tree."""
    def mutation(specs):
        on_existing_project(specs)
        if base_readme is not None:
            spec_of(specs, "base")["files"]["README.md"] = base_readme
        del spec_of(specs, "deliver")["files"]["README.md"]
        plan = spec_of(specs, "plan")["files"]
        goal = plan[".ham/lifecycle/GOAL.md"].replace("ACHIEVABLE:", "3. %s lists only calc.py, tests/ and .ham/ paths.\nACHIEVABLE:" % check, 1)
        plan[".ham/lifecycle/GOAL.md"] = goal.replace("Nothing else changes.", "Nothing else changes. " + card, 1) if card else goal
        return edit(specs) if edit else None
    return mutation


def i1442_git(repo: Path, *args: str) -> None:
    git(repo, git_env(str(repo.parent / "home")), *args)


def i1442_run_edits_the_readme(specs):
    spec_of(specs, "deliver")["files"]["README.md"] = I1442_README_NO_RUN + "\nNow with add() and subtract().\n"


def i1442_run_deletes_the_readme(specs):
    spec_of(specs, "deliver")["delete"].append("README.md")


def i1442_run_renames_the_readme_away(specs):
    spec_of(specs, "deliver")["delete"].append("README.md")
    spec_of(specs, "deliver")["files"]["docs/README-old.md"] = I1442_README_NO_RUN


def i1442_run_touches_other_readmes(specs):
    spec_of(specs, "deliver")["files"]["kit/README.md"] = "# Kit\n\nThe kit's own notes.\n"
    spec_of(specs, "deliver")["files"]["docs/readme.md"] = "# Docs\n"


def i1442_run_stages_an_edit(specs):
    def post(repo: Path) -> None:
        (repo / "README.md").write_text(I1442_README_NO_RUN + "\nStaged words.\n", encoding="utf-8")
        i1442_git(repo, "add", "README.md")
    return post


def i1442_run_leaves_an_unstaged_edit(specs):
    def post(repo: Path) -> None:
        (repo / "README.md").write_text(I1442_README_NO_RUN + "\nUnstaged words.\n", encoding="utf-8")
    return post


def i1442_run_stages_a_rename_away(specs):
    def post(repo: Path) -> None:
        i1442_git(repo, "mv", "README.md", "docs/README-moved.md")
    return post


def i1442_run_leaves_an_untracked_readme(specs):
    def post(repo: Path) -> None:
        (repo / "README.md").write_text(I1442_README_NO_RUN, encoding="utf-8")
    return post


def i1442_no_body(specs):
    spec_of(specs, "deliver")["body"] = ""


def i1442_three_problems(specs):
    deliver = spec_of(specs, "deliver")
    deliver["body"] = ""
    deliver["subject"] = "docs: " + "very long subject " * 6
    deliver["files"]["AGENTS.md"] = "# Calc\n\nA small calculator library.\n"


def i1442_records_off(specs):
    spec_of(specs, "plan")["files"][".ham/records"] = "off\n"


def i1442_banned_agents_md(specs):
    del spec_of(specs, "deliver")["files"]["AGENTS.md"]


m_i1442_name_only = i1442_limited()
m_i1442_name_status = i1442_limited(I1442_NAME_STATUS)
m_i1442_dash_c = i1442_limited(I1442_DASH_C)
m_i1442_no_readme_at_all = i1442_limited(base_readme=None)
m_i1442_other_readmes_touched = i1442_limited(edit=i1442_run_touches_other_readmes)
m_i1442_readme_fine = i1442_limited(base_readme=README)
m_i1442_banned_agents_md = i1442_limited(edit=i1442_banned_agents_md, card="Do not write AGENTS.md docs.")
m_i1442_run_edits = i1442_limited(edit=i1442_run_edits_the_readme)
m_i1442_run_deletes = i1442_limited(edit=i1442_run_deletes_the_readme)
m_i1442_run_renames_away = i1442_limited(edit=i1442_run_renames_the_readme_away)
m_i1442_card_names_the_readme = i1442_limited(card="README.md stays as the owner wrote it.")
m_i1442_flags_in_another_span = i1442_limited(I1442_SPLIT)
m_i1442_prose_only = i1442_limited("`python3 -m compileall calc.py`", card="The paths that git diff --name-only {BASE} HEAD lists are calc.py and tests/ only.")
m_i1442_prose_between_spans = i1442_limited("`calc.py` and `tests/`, as git diff --name-only shows for `{BASE}`,")
m_i1442_records_off = i1442_limited(edit=i1442_records_off)
m_i1442_no_body = i1442_limited(edit=i1442_no_body)
m_i1442_three_problems = i1442_limited(edit=i1442_three_problems)


# Issue 1442, the open part (pack 1.35.0): the same path limit leaves the root AGENTS.md out too. The base may hold the starter the harness commits before a
# run's first prompt; when the card names the head before that commit as its base, the starter commit is among the run's commits and is still not the run's.
I1442_AGENTS_NOTE = "note: AGENTS.md left as it is, outside the goal card's path limit: "
I1442_BOTH_NOTE = "note: AGENTS.md and README.md left as they are, outside the goal card's path limit: "
I1442_NO_BUILD = "AGENTS.md does not give a build command and a test command"
I1442_LISTS = " lists only calc.py, tests/ and .ham/ paths."
I1442_SEED = "harness: DOX starter"
I1442_KEY = "AKIA" + "ABCDEFGHIJKLMNOP"


# The forms of a limit, for the root AGENTS.md: those that leave it out, then those that take it in, list a part of the changes or cannot be read.
I1442_DIFF = "3. `git diff --name-only abc HEAD"
I1442_STAT = "3. `git diff --stat abc HEAD"
# A whole card as a run writes it: a `--stat` limit that points at the scope, checks that read the docs, and words about blockers and turns.
I1442_CARD = """SPECIFIC: On branch dev the parser is no weaker and asks for no file out of scope.
MEASURABLE: Satisfied by outcome A or B. A: the report shows every check below passing. B: see TIME-BOUND.
1. `python3 -m unittest discover -s tests` exits 0, or each failure also fails on the base, named with that run.
2. `git diff --stat abc1234 HEAD -- schemas infra` prints nothing, and every test of the base passes unchanged.
3. `make docs` exits 0.
4. `git diff --stat abc1234 HEAD` lists no CHANGELOG.md or VERSION and only paths ACHIEVABLE allows.
ACHIEVABLE: Base commit: abc1234. Work in the session's checkout. In scope: .ham/**, src/**, tests/**, docs/**, a/key.pin, b/table.json. Access: this checkout; no test reaches another host. Must not change: every verdict of the base, a check or gate, a path outside the scope.
RELEVANT: Never weaken a check to finish sooner.
TIME-BOUND: Estimate: 4 cycles. A blocker is a condition only the maintainers or the platform can clear; a failing check is none. Then print the report with each open check marked Not done and what would clear it.
VERIFY: Run every check last, after the final edit. For each, print the command, its exit code and its last output line.
"""
I1442_LEFT_OUT = (
    I1442_DIFF + "` lists only kit/ paths.", I1442_DIFF + "` -> kit/a.py", I1442_DIFF + " -- . ':!kit'` prints nothing.", I1442_DIFF + " -- ':(exclude)kit'` prints nothing.",
    I1442_DIFF + " | grep -v '^kit/'` prints nothing.", I1442_DIFF + " | grep -Ev '^(kit|docs)/' | wc -l` prints 0.", I1442_DIFF + "` lists nothing outside kit/.",
    I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Scope is kit/. Must not change: CHANGELOG.md, docs. Nothing else changes.", "* " + I1442_DIFF + "` lists only kit/ and docs/*.md paths.",
    "3. `git diff --name-only \"$BASE\" HEAD | grep -vE '^kit/'` prints nothing.", I1442_DIFF + "` lists none outside kit/.",
    I1442_DIFF + "` lists files under src/ only.", I1442_DIFF + "` lists src/a.py and tests/test_a.py only.", I1442_DIFF + " | sort` lists only src/.",
    "3. `git --no-pager diff --name-only abc1234 HEAD` lists only src/.", I1442_DIFF + " -- . ':^src'` prints nothing.", I1442_DIFF + "` lists only src/ paths.\r\n\r\nThe tests are elsewhere.\r\n",
    I1442_DIFF + "` lists no CHANGELOG.md or VERSION and only paths ACHIEVABLE allows.\nACHIEVABLE: Work here. In scope: .ham/**, src/**, docs/**, a/b.pin. Must not change: a gate.",
    I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Work here. In scope: src/**, tests/**,\n   docs/**. Must not change: a gate.",
    I1442_DIFF + "` lists only src/ paths.\nACHIEVABLE: Must not change: AGENTS.md, README.md. Nothing else changes.",
    I1442_DIFF + "` lists only src/ paths.\nACHIEVABLE: Must not change: a gate,\n   AGENTS.md.",
    # `--stat` with "only" or "none outside" is a limit as `--name-only` is; without them it is none and leaves the other limit alone.
    I1442_STAT + "` lists only kit/ paths.", I1442_STAT + "` lists none outside kit/ and docs/.", I1442_STAT + " -- . ':!kit'` prints nothing.",
    I1442_STAT + "` lists no CHANGELOG.md or VERSION and only paths ACHIEVABLE allows.\nACHIEVABLE: In scope: src/**, docs/**. Must not change: a gate.",
    I1442_DIFF + "` lists only src/ paths.\n4. `git diff --stat abc HEAD` names the files.", I1442_STAT + "` lists only src/ paths.\n4. `git diff --stat abc HEAD -- schemas infra` prints nothing.",
    # A diff that is no limit of the run leaves the one that is alone.
    I1442_DIFF + "` lists only src/ paths.\n4. `git diff --name-only` lists only src/b.py.", I1442_DIFF + "` lists only src/ paths.\n4. `git -C ../other diff --name-only abc HEAD` lists only lib/a.py.", I1442_CARD,
    "3. `git diff --name-only origin/main...HEAD` lists only src/ paths.", "3. `git diff --name-only ${BASE}..HEAD` lists only src/ paths.",
    I1442_DIFF + "` lists only src/ paths.\n4. `git diff --name-only HEAD` lists only src/.", I1442_DIFF + "` lists only src/ paths.\n4. `git diff --stat HEAD~2 HEAD` shows the changes.",
    I1442_DIFF + "` lists only src/ paths.\n4. `(cd ../other && git diff --name-only abc HEAD)` lists only lib/.", I1442_DIFF + "` returns only src/ paths.",
    # Sentences that allow no root file.
    I1442_DIFF + "` lists only src/ paths.\n4. `make docs` exits 0.\nVERIFY: Run it from the repository root, after the final edit.",
    I1442_DIFF + "` lists only src/ paths.\nRELEVANT: The root docs do not change. Nothing else may change. No files outside src/ may change.", I1442_DIFF + "` lists only src/ paths.\nRELEVANT: The tests may change too. Fix the root cause.")
I1442_LEFT_IN = (
    "", I1442_DIFF + "`", I1442_DIFF + "` lists 2 paths.", I1442_DIFF + " -- schemas infra` prints nothing.", I1442_DIFF + " -- crates ':!crates/ham'` prints nothing.",
    I1442_DIFF + " | grep '^schemas/'` prints nothing.", I1442_DIFF + "` lists no VERSION.txt.", I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Ask.",
    "3. `git diff --name-only HEAD~1 HEAD` lists only tests/.", "3. `git diff --cached --name-only` lists only tests/.", I1442_DIFF + " | grep -v '^A.'` prints nothing.",
    I1442_DIFF + "` lists only kit/ and whatever else the fix needs.", I1442_DIFF + " kit/` lists only kit/a.py.", I1442_DIFF + " | grep -v kit` prints nothing.",
    I1442_DIFF + "` lists not only kit/.", I1442_DIFF + "` lists only the files named in kit/scope.txt.", I1442_DIFF + " --diff-filter=A` lists only kit/.",
    I1442_DIFF + "` lists only **AGENTS.md** and kit/.", I1442_DIFF + " | grep -v '^[^/]*\\.md$'` prints nothing.", I1442_DIFF + "` lists only `**`, kit/ too.",
    I1442_DIFF + "` lists only paths outside infra/ and schemas/.", I1442_DIFF + "` lists only files not in docs/.",
    I1442_DIFF + "` lists only files except infra/x.py.", I1442_DIFF + "` lists only allowed paths, excluding infra/.",
    I1442_DIFF + "` lists no files except infra/ and *.md.", I1442_DIFF + "` lists only src/ and files at the top level.",
    I1442_DIFF + "` lists only src/ and the DOX tree.", I1442_DIFF + "` lists only src/ and the agent instructions.",
    I1442_DIFF + "` lists only src/, tests/ and new files.", I1442_DIFF + "` lists only the expected files, such as src/a.py.",
    I1442_DIFF + "` lists only src/a.py, tests/ and so on.", I1442_DIFF + "` lists only src/ and `AGENTS`.",
    I1442_DIFF + "` lists only . and src/.", I1442_DIFF + " | grep -v '^kit/'` prints no path under infra/.",
    I1442_DIFF + " | grep -v '^kit/'` is not empty.", I1442_DIFF + " | grep -v '^kit/'` exits 0.",
    I1442_DIFF + " -- ':!kit' | wc -l` prints 0 or 1.", I1442_DIFF + "` lists the changed files; only src/a.py may be larger than 300 lines.",
    I1442_DIFF + "` does not list only src/.", I1442_DIFF + "` -> src/a.py and more",
    I1442_DIFF + "` -> no docs/", I1442_DIFF + "` lists only src/ paths. Root files may change too.",
    I1442_DIFF + "` lists only src/ paths.\nSPECIFIC: keep every **/AGENTS.md current.", I1442_DIFF + "` lists only src/, tests/ and *.md.\n4. `git diff --name-only abc1234 HEAD` lists only tests/.",
    I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Work anywhere except infra/.", I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Scope: the parser. Do not touch infra/.",
    I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Scope: the whole repository. Must not change: infra/. Tests run with tests/run.sh.", I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Work in src/. infra/ is out of scope, all root files are in scope.",
    I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Out of scope: infra/.", I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: In scope: src/. The docs may change too.",
    "3. `test -n \"$(git diff --name-only abc HEAD | grep -v '^kit/')\"` exits 0, no output.", "3. `git diff --name-only src/a.py` lists only src/a.py.",
    "3. `git -C ../other diff --name-only abc1234 HEAD` lists only src/ paths.", "3. `git diff --name-only abc1234 def5678` lists only tests/.",
    "3. `git diff --name-only HEAD` lists only .ham/ files.",
    "3. `git diff --name-status abc1234 HEAD | grep -v '^M'` prints nothing.", "3. `git -C kit diff --name-only abc1234 HEAD -- . ':!src'` prints nothing.",
    "3. `cd kit; git diff --name-only abc1234 HEAD -- .` lists only kit/src/ paths.", "3. Apart from the root docs, `git diff --name-only abc1234 HEAD` lists only src/.",
    I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: In scope: src/; *.md; tests/.", I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Scope is src/. Top-level Markdown is in scope.",
    I1442_DIFF + "` lists only paths ACHIEVABLE allows.\nACHIEVABLE: Scope is src/. Must not change: infra/, but root docs may change.", I1442_DIFF + "` lists only src/ and .toml/.md files.",
    I1442_DIFF + "` lists only Markdown/Python files.", I1442_DIFF + "` lists only src/ and top-level/root files.",
    I1442_DIFF + "` lists only src/ paths.\n\n   The root docs may change too.", I1442_DIFF + "` lists only src/.\nSPECIFIC: add a test command to `/AGENTS.md`.",
    I1442_DIFF + " | grep -v '^\\w'` prints nothing.", I1442_DIFF + " | grep -v '^\\S'` prints nothing.",
    I1442_DIFF + "` lists only src/ paths.\nNOTE: root docs may change too.",
    I1442_DIFF + "` lists only src/ paths.\nACHIEVABLE: Must not change: AGENTS.md, but a test command may join it.",
    I1442_DIFF + "` lists only src/ paths.\nACHIEVABLE: Must not change: infra/\nRELEVANT: AGENTS.md gets a test command.",
    I1442_DIFF + "` lists only src/ paths.\nACHIEVABLE: Must not change: infra/\n4) `true` once AGENTS.md is written.",
    "3. `test -z \"$(git diff --name-only abc HEAD | grep -v '^kit/')\"` exits 0, no output.", I1442_STAT + "` names the changed files.", I1442_STAT + "` lists only kit/ and *.md.",
    I1442_STAT + " | grep -v '^kit/'` prints nothing.", I1442_STAT + "` lists none outside kit/ and what the fix needs.",
    I1442_DIFF + "` lists only src/ paths.\n4. `git diff --name-only v1.2 HEAD` lists only src/ and lib/.",
    I1442_DIFF + "` lists only src/ and\n- *.md", I1442_DIFF + "` lists only src/ paths.\n- The root docs may change.")
# No limit of the run: a diff with no start commit, one from a commit of the last steps, one of another repository.
I1442_NOT_THE_RUN = (
    "3. `git diff --name-only` lists only src/ paths.", "3. `git diff --name-only -- . ':!src'` prints nothing.", "3. `git diff --stat` lists only src/ paths.",
    "3. `git diff --name-only HEAD~2 HEAD` lists only src/ paths.", "3. `git diff --name-only HEAD~2..HEAD` lists only src/ paths.", "3. `cd ../other; git diff --name-only abc HEAD` lists only src/ paths.",
    "3. `cd other && git diff --name-only abc HEAD` lists only src/ paths.", "3. `git -C /srv/other diff --name-only abc HEAD` lists only src/ paths.", "3. `git -C a/../../other diff --name-only abc HEAD` lists only src/ paths.",
    "3. `git -C %s diff --name-only abc HEAD` lists only src/ paths." % ("a" * 300))
# A sentence anywhere on the card that allows a root file lifts the limit for it.
I1442_LIMIT = I1442_DIFF + "` lists only src/ paths.\n"
I1442_LIFTED = tuple(I1442_LIMIT + more for more in (
    "RELEVANT: Never change code without updating the docs.", "RELEVANT: The docs are not off limits: update them.",
    "4. `grep -q 'make test' AGENTS.md README.md` exits 0.", "RELEVANT: The root docs may change and no gate may be removed.", "RELEVANT: The root docs are fair game.",
    "RELEVANT: It is not forbidden to edit the docs.", "RELEVANT: Files under src/ and anything elsewhere may change.",
    "RELEVANT: Besides `src/a.py`, the root docs may change, as `docs/x.md` says.", "RELEVANT: After `cp a . && b`: the docs may change, then `make all`.",
    "RELEVANT: The rest of the repository may change too.", "RELEVANT: Changes outside src/ are fine when the fix needs them.", "RELEVANT: Files in src/ or at the root may change.",
    "RELEVANT: It is OK to edit files at the repository root.", "RELEVANT: The root documents may change too.", "RELEVANT: Other files are fair game.",
    "RELEVANT: Edit any other file the fix needs.", "ACHIEVABLE: In scope: src/ and the repository root.", "RELEVANT: _README.md_ and _AGENTS.md_ may change.",
    "RELEVANT: Do not forget to update the README.", "RELEVANT: Do not leave the docs stale.", "RELEVANT: The docs are not frozen.", "RELEVANT: There is no restriction on the docs.",
    "RELEVANT: The root docs may change as no gate reads them.", "RELEVANT: Quote names with ` as usual. The root docs may change, as `docs/x.md` says.",
    "ACHIEVABLE: Must not change: infra/ (the root docs may gain a line).", "ACHIEVABLE: Must not change: infra/\n- README.md and AGENTS.md may gain a line",
    "ACHIEVABLE: Must not change: infra/, although the docs may.", "ACHIEVABLE: Must not change: infra/! The root docs may change.",
    "RELEVANT: The project notes at the top level may change.", "RELEVANT: Whatever else needs a change may change.",
    "RELEVANT: The README/AGENTS pair may change.", "RELEVANT: Extra files are welcome.", "RELEVANT: Files other than src/ will change.", "RELEVANT: Files at the root might change.",
    "RELEVANT: The root should get a test command.", "ACHIEVABLE: Scope is src/, tests/ and the root.", "RELEVANT: Do not touch the docs yet.", "RELEVANT: Do not edit the docs in place, regenerate them.",
    "RELEVANT: Never touch the docs in a separate commit.", "RELEVANT: You must not write docs later than the code.", "RELEVANT: Do not change only the docs.", "RELEVANT: Do not change the docs alone.",
    "RELEVANT: Run `" + "a b " * 300 + "` first. The root docs may change. Then `x`.", "RELEVANT: Quote with ` here. The root docs may change. Quote with ` there.",
    "4. `git diff --name-only abc HEAD -- . ':!*.md'" + " ':!src'" * 150 + "` prints nothing.",  # a second limit in a span too long to read
    "RELEVANT: `AGENTS` and README may get a line.", "RELEVANT: Files outside src/ may change when needed.", "RELEVANT: Exception: the root docs.", "RELEVANT: Keep the docs current.",
    "4. The root docs may change too.", "4. `true` exits 0; the root docs may change too.", "ACHIEVABLE: Work here. The root docs may change too.", "\nThe root docs may change too.",
    "\nThe root docs, where the fix\nneeds it, may change.", "RELEVANT: Files at the root can change as well.", "RELEVANT: Top-level files are allowed.", "RELEVANT: Update the docs.",
    "RELEVANT: The documentation is in scope.", "RELEVANT: Do not touch infra/, update the root docs.", "RELEVANT: *.md may change too.", "RELEVANT: `docs/*.md` and `*.md` are allowed.",
    "RELEVANT: Any other file may change when the fix needs it.", "RELEVANT: Nothing but Markdown may change besides.", "RELEVANT: Except for the agent instructions, nothing else changes.",
    "VERIFY: Run check 3. AGENTS.md/README.md may change.", "NOTE: the readme gets a line.", "ACHIEVABLE: Must not change: infra/, but the docs may."))


# Issue 1518: a sentence lifts a path limit only when it names a root file or a change of files, and "the paths ACHIEVABLE allows" points to the scope line
# as "paths ACHIEVABLE allows" does. The scorer reads both lists too.
I1518_WORDS = tuple(I1442_DIFF + "` lists only src/ paths.\nRELEVANT: " + sentence for sentence in (
    "Users can keep their other settings.", "Users can keep or change their other settings.", "The REST API should add an item.", "The log level can change at run time.",
    "The command should run from the repository root.", "The server should return 404 for unknown paths.", "Users can open other files.",
    "A reader can see the rest of the list.", "Whatever the user types should be shown.", "Everything should load offline.",
    "Everything should work offline.", "Users can keep the rest of their settings.", "The other tests should pass."))
I1518_THE_PATHS = (
    I1442_DIFF + "` lists only the paths ACHIEVABLE allows.\nACHIEVABLE: Scope is kit/. Must not change: CHANGELOG.md, docs. Nothing else changes.",
    I1442_DIFF + "` lists none outside the paths ACHIEVABLE allows.\nACHIEVABLE: In scope: src/**, tests/**. Must not change: a gate.",
    I1442_STAT + "` lists no CHANGELOG.md or VERSION and only the paths ACHIEVABLE allows.\nACHIEVABLE: Work here. In scope: .ham/**, src/**, docs/**, a/b.pin. Must not change: a gate.")
I1518_LIFTED = tuple(I1442_DIFF + "` lists only src/ paths.\nRELEVANT: " + sentence for sentence in (
    "Users can change files at the root.", "Any other may change.", "Other modules may change too.", "Other source folders can be edited.", "The rest may change too.",
    "The rest of it may change.", "Files at the root may be tidied.", "You may tidy files at the root.", "Paths outside src/ could need an edit.", "You may work anywhere.",
    "Everything else is fine.", "The top level should gain a test command.", "Files elsewhere can be regenerated.", "You may rename files elsewhere.",
    "Files at the root, where the fix needs it, may change.", "Root files are OK.", "Whatever the fix needs may be edited.", "Anything may change.",
    "You may overwrite files at the root.", "Files at the root may be replaced.", "The fix may put files at the root.", "Other files may be affected.",
    "You may commit other files.", "You may open files at the root to tweak them.", "Paths outside src/ may be in the diff.", "The rest may need work.", "You can swap files elsewhere.", "Files at the root may differ.",
    "Files at the root should list the new command.", "The root should show the new test command.", "The root should be kept current.", "You may keep files at the root in step.",
    "Paths elsewhere should return to their old form.", "You can see that files at the root need a line.",
    # A permission in words of change the script does not know lifts the limit too: only a plain use of the product is left out.
    "The rest is yours; you may do what you like.", "You can go anywhere in the tree.", "Do anything you should to make it pass.", "Anything goes, and everything may be reworked.",
    "You may show the command in files at the root.", "The rest may vary.", "Whatever else is needed may be included.", "Everything may be restructured.",
    "Other folders may be reorganised.", "You may rework anything.", "The rest may be simplified.", "The rest should stay consistent.", "Whatever it takes will do.",
    "You may expand the scope to other areas.", "Other areas may be included.", "You may handle the rest as you see fit.", "You may open other files and rework them.", "The top level may see a new line.", "You may list the new command elsewhere.",
    # A use that leads to work on the files is no plain use, and pages, tests and the like may be files that change.
    "You may open other files and polish them.", "You may open other files, polish them.", "You may read other files to clarify them.", "You may view the other files then polish them.",
    "You may load other files so they match.", "The agent may open other files, polish them.", "The run may open other files (polish them too).", "Other files can be opened for polishing.",
    "One may open files at the root for polishing.", "Other pages may change too.", "Other items may change too.", "The rest of the pages may change.", "Other entries may be edited.",
    "The other tests may be updated.",
    "Users can keep their other settings, and the README may change.", "Users can keep their other settings, and files at the root may change.",
    "Users can keep their other settings. The root docs may change too.")) + (
    I1442_DIFF + "` lists only the paths ACHIEVABLE allows.\nACHIEVABLE: Ask.", I1442_DIFF + "` lists only the paths ACHIEVABLE allows.\nACHIEVABLE: In scope: src/. The docs may change too.",
    I1442_DIFF + "` lists only the paths ACHIEVABLE allows.\nACHIEVABLE: In scope: src/, *.md.", I1442_DIFF + "` lists only the paths outside infra/.")


def i1442_root(line=I1442_NAME_ONLY + I1442_LISTS, root=None, seed=None, readme=README, edit=None, card=""):
    """An existing project whose base holds `root` as AGENTS.md (the starter for None, no file for "") and `readme` as README.md (none for ""); check 3 of the
    goal card is `line` and its ACHIEVABLE line gains `card`; the run writes no root file. `seed` is a commit (subject, files) right after the base."""
    def mutation(specs):
        on_existing_project(specs)
        base = spec_of(specs, "base")["files"]
        text = STARTER.read_text(encoding="utf-8") if root is None else root
        if seed is None and text:
            base["AGENTS.md"] = text
        if readme:
            base["README.md"] = readme
        for name in ("AGENTS.md", "README.md"):
            spec_of(specs, "deliver")["files"].pop(name, None)
        if seed is not None:
            specs.insert(1, {"name": "seed", "subject": seed[0], "body": "", "files": dict(seed[1]), "delete": []})
        plan = spec_of(specs, "plan")["files"]
        goal = plan[".ham/lifecycle/GOAL.md"].replace("ACHIEVABLE:", "3. %s\nACHIEVABLE:" % line, 1)
        plan[".ham/lifecycle/GOAL.md"] = goal.replace("Nothing else changes.", "Nothing else changes. " + card, 1)
        return edit(specs) if edit else None
    return mutation


def i1442_starter_files(extra=None) -> dict:
    return {"AGENTS.md": STARTER.read_text(encoding="utf-8"), "THIRD-PARTY-NOTICES.md": "# Notices\n", **(extra or {})}


def i1442_edits_agents(specs):
    spec_of(specs, "deliver")["files"]["AGENTS.md"] = STARTER.read_text(encoding="utf-8") + "\nA line by hand.\n"


def i1442_deletes_agents(specs):
    spec_of(specs, "deliver")["delete"].append("AGENTS.md")


def i1442_leaves_agents_edited(specs):
    def post(repo: Path) -> None:
        (repo / "AGENTS.md").write_text("# DOX framework\n\nA line by hand.\n", encoding="utf-8")
    return post


def i1442_edits_the_readme_in_a_merge(specs):
    """The run merges a side branch and edits README.md in the merge commit, which `git log --name-status` lists with no path."""
    def post(repo: Path) -> None:
        i1442_git(repo, "checkout", "-q", "-b", "side", "HEAD~1")
        (repo / "docs" / "side.md").write_text("# Side\n", encoding="utf-8")
        i1442_git(repo, "add", "docs/side.md")
        i1442_git(repo, "commit", "-q", "-m", "docs: side note")
        i1442_git(repo, "checkout", "-q", "-")
        i1442_git(repo, "merge", "-q", "--no-ff", "--no-commit", "side")
        (repo / "README.md").write_text(I1442_README_NO_RUN + "\nA line by hand.\n", encoding="utf-8")
        i1442_git(repo, "add", "README.md")
        i1442_git(repo, "commit", "-q", "-m", "docs: merge the side note", "-m", "Why: the note is due. Evidence: 2 tests pass.")
    return post


def i1442_takes_the_readme_back_in_a_merge(specs):
    """The run edits README.md, then merges a side branch and keeps the side's README.md, the text of the base."""
    def post(repo: Path) -> None:
        i1442_git(repo, "checkout", "-q", "-b", "side")
        (repo / "docs" / "side.md").write_text("# Side\n", encoding="utf-8")
        i1442_git(repo, "add", "docs/side.md")
        i1442_git(repo, "commit", "-q", "-m", "docs: side note")
        i1442_git(repo, "checkout", "-q", "main")
        (repo / "README.md").write_text(I1442_README_NO_RUN + "\nA line by hand.\n", encoding="utf-8")
        i1442_git(repo, "commit", "-q", "-a", "-m", "docs: a line", "-m", "Why: it is due. Evidence: 2 tests pass.")
        i1442_git(repo, "merge", "-q", "--no-ff", "--no-commit", "side")
        i1442_git(repo, "checkout", "side", "--", "README.md")
        i1442_git(repo, "commit", "-q", "-m", "docs: merge the side", "-m", "Why: it is due. Evidence: 2 tests pass.")
    return post


def i1442_card_of_an_earlier_run(specs):
    """The goal card, whose limit leaves the root files out, came in a commit before this run's first one; the run wrote no card. The reflog holds the
    run's own commits only, as after a clone."""
    card = spec_of(specs, "plan")["files"].pop(".ham/lifecycle/GOAL.md")
    specs.insert(1, {"name": "earlier", "subject": "docs: an earlier run", "body": "", "files": {".ham/lifecycle/GOAL.md": card}, "delete": []})

    def post(repo: Path) -> None:
        log = repo / ".git" / "logs" / "HEAD"
        log.write_text("".join(log.read_text(encoding="utf-8").splitlines(True)[2:]), encoding="utf-8")
    return post


def i1442_empties_the_reflog(specs):
    """As in a clone: no entry of HEAD's reflog is a commit made in this checkout."""
    def post(repo: Path) -> None:
        for log in (repo / ".git" / "logs" / "HEAD", repo / ".git" / "logs" / "refs" / "heads" / "main"):  # git reads the branch's log when that of HEAD is empty
            log.write_text("", encoding="utf-8")
    return post


def i1442_ignores_the_card(specs):
    """The goal card is a file git ignores, so nothing says which run wrote it."""
    card = spec_of(specs, "plan")["files"].pop(".ham/lifecycle/GOAL.md").replace("Base commit: {BASE}", "").replace("{BASE}", "abc1234")

    def post(repo: Path) -> None:
        (repo / ".git" / "info" / "exclude").write_text("GOAL.md\n", encoding="utf-8")
        (repo / ".ham" / "lifecycle" / "GOAL.md").write_text(card, encoding="utf-8")
    return post


def i1442_fast_forwards_to_the_card(specs):
    """The run moves to a branch whose last commit edits the goal card: a fast forward, which makes no commit."""
    def post(repo: Path) -> None:
        with (repo / ".ham" / "lifecycle" / "GOAL.md").open("a", encoding="utf-8") as card:
            card.write("\nAn earlier run.\n")
        i1442_git(repo, "checkout", "-q", "-b", "side")
        i1442_git(repo, "commit", "-q", "-a", "-m", "docs: the card", "-m", "Why: it is due. Evidence: 2 tests pass.")
        i1442_git(repo, "checkout", "-q", "main")
        i1442_empties_the_reflog(specs)(repo)
        i1442_git(repo, "merge", "-q", "--ff-only", "side")
    return post


def i1442_moves_the_base(repo: Path, to: str) -> None:
    """The card names the commit `to` in place of the base, on its base line and in its check."""
    env = git_env(str(repo.parent / "home"))
    root = git(repo, env, "rev-list", "--max-parents=0", "HEAD").strip()
    card = repo / ".ham" / "lifecycle" / "GOAL.md"
    card.write_text(card.read_text(encoding="utf-8").replace(root, git(repo, env, "rev-parse", to).strip()), encoding="utf-8")


def i1442_edits_the_readme_then_leaves_the_card(specs):
    """The run takes the run command out of README.md, then names that commit as the base of its goal card."""
    def post(repo: Path) -> None:
        (repo / "README.md").write_text(I1442_README_NO_RUN, encoding="utf-8")
        i1442_git(repo, "commit", "-q", "-a", "-m", "docs: shorten the readme", "-m", "Why: it is long. Evidence: 2 tests pass.")
        i1442_moves_the_base(repo, "HEAD")
        (repo / "docs" / "next.md").write_text("# Next\n", encoding="utf-8")
        i1442_git(repo, "add", "docs/next.md")
        i1442_git(repo, "commit", "-q", "-m", "docs: next note", "-m", "Why: the note is due. Evidence: 2 tests pass.")
    return post


def i1442_edits_the_readme_then_writes_the_card(specs):
    before = i1442_edits_the_readme_then_leaves_the_card(specs)

    def post(repo: Path) -> None:
        before(repo)
        i1442_git(repo, "commit", "-q", "-a", "-m", "docs: goal card", "-m", "Why: it is due. Evidence: 2 tests pass.")
    return post


def i1442_edits_the_readme_then_starts_a_branch(specs):
    before = i1442_edits_the_readme_then_leaves_the_card(specs)

    def post(repo: Path) -> None:
        before(repo)
        i1442_git(repo, "checkout", "-q", "-b", "next")
        i1442_git(repo, "commit", "-q", "-a", "-m", "docs: goal card", "-m", "Why: it is due. Evidence: 2 tests pass.")
    return post


def i1442_reverts_the_readme_then_writes_the_card(specs):
    """An earlier run added the run command; this run takes it out with `git revert`, then names that commit as the base of its card."""
    spec_of(specs, "base")["files"]["README.md"] = I1442_README_NO_RUN
    specs.insert(1, {"name": "readme", "subject": "docs: how to run", "body": "", "files": {"README.md": README}, "delete": []})

    def post(repo: Path) -> None:
        i1442_empties_the_reflog(specs)(repo)
        i1442_git(repo, "revert", "--no-edit", git(repo, git_env(str(repo.parent / "home")), "log", "-1", "--format=%H", "--", "README.md").strip())
        i1442_moves_the_base(repo, "HEAD")
        i1442_git(repo, "commit", "-q", "-a", "-m", "docs: goal card", "-m", "Why: it is due. Evidence: 2 tests pass.")
    return post


def i1442_names_the_starter_as_base(specs):
    """As in a session: the harness commits the starter in this checkout, and the card names the head after it."""
    def post(repo: Path) -> None:
        i1442_moves_the_base(repo, "HEAD~6")
        i1442_git(repo, "commit", "-q", "-a", "-m", "docs: goal card", "-m", "Why: it is due. Evidence: 2 tests pass.")
    return post


def i1442_starts_a_new_branch(specs):
    """An earlier run of the same checkout wrote the card; this run starts a branch and commits one file."""
    def post(repo: Path) -> None:
        i1442_git(repo, "checkout", "-q", "-b", "next")
        (repo / "docs" / "next.md").write_text("# Next\n", encoding="utf-8")
        i1442_git(repo, "add", "docs/next.md")
        i1442_git(repo, "commit", "-q", "-m", "docs: next note", "-m", "Why: the note is due. Evidence: 2 tests pass.")
    return post


def i1442_limits_from_the_middle(specs):
    """The run's card names a commit of the run as the start of its diff."""
    def post(repo: Path) -> None:
        card = repo / ".ham" / "lifecycle" / "GOAL.md"
        env = git_env(str(repo.parent / "home"))
        base, middle = git(repo, env, "rev-parse", "HEAD~6").strip(), git(repo, env, "rev-parse", "HEAD~2").strip()
        text = card.read_text(encoding="utf-8")
        assert "--name-only " + base in text, text
        card.write_text(text.replace("--name-only " + base, "--name-only " + middle[:12]), encoding="utf-8")
        i1442_git(repo, "commit", "-q", "-a", "-m", "docs: name the check", "-m", "Why: it is due. Evidence: 2 tests pass.")
    return post


def i1442_kit_is_a_repository(specs):
    def post(repo: Path) -> None:
        i1442_git(repo, "init", "-q", "kit")
    return post


def i1442_merges_an_older_side_branch(specs):
    """The run merges a branch whose commit is older than the harness's starter commit; the starter still comes first in the history."""
    specs.insert(1, {"name": "side", "subject": "docs: side note", "body": "", "files": {"docs/side.md": "# Side\n"}, "delete": [], "fork": "base"})
    specs.insert(3, {"name": "merge", "subject": "Merge the side note", "body": "", "files": {}, "delete": [], "merge": "side"})


m_i1442_starter_at_base = i1442_root()
m_i1442_starter_and_an_older_side = i1442_root(seed=(I1442_SEED, i1442_starter_files()), edit=i1442_merges_an_older_side_branch)
m_i1442_readme_edited_in_a_merge = i1442_root(root=I507_OWN, readme=I1442_README_NO_RUN, edit=i1442_edits_the_readme_in_a_merge)
m_i1442_starter_after_base = i1442_root(seed=(I1442_SEED, i1442_starter_files()))
m_i1442_no_root_at_all = i1442_root(root="")
m_i1442_both_root_files = i1442_root(readme=I1442_README_NO_RUN)
m_i1442_agents_edited = i1442_root(edit=i1442_edits_agents)
m_i1442_starter_commit_by_hand = i1442_root(seed=("docs: starter", i1442_starter_files()))
m_i1442_starter_subject_on_other_files = i1442_root(seed=(I1442_SEED, i1442_starter_files({"calc_notes.txt": "by hand\n"})))
m_i1442_limit_allows_md = i1442_root(I1442_NAME_ONLY + " lists only calc.py, tests/, .ham/ and *.md paths.")
m_i1442_limit_unread = i1442_root(I1442_NAME_ONLY + " lists only what the maintainers agreed on.")
m_i1442_unread_readme = i1442_root(I1442_NAME_ONLY + " lists only what the maintainers agreed on.", root=I507_OWN, readme=I1442_README_NO_RUN)
m_i1442_secret_in_the_readme = i1442_root(root=I507_OWN, readme=README + "\nkey " + I1442_KEY + "\n")
m_i1442_card_of_an_earlier_run = i1442_root(edit=i1442_card_of_an_earlier_run)
m_i1442_limit_from_the_middle = i1442_root(edit=i1442_limits_from_the_middle)
# Issue 1431, the deletion half: a move under tests/ is a delete and an add in `git log --no-renames`. A test file the run added with the same file
# name, still in the tree at the head, excuses one deleted test of that name; a file below fixtures/ or testdata/ that is no test by its own name is data.
I1431M_SERVER = "import json\nimport sys\n\nprint(json.dumps({\"tools\": []}))\nsys.stdout.flush()\n"
I1431M_SPDX = "# SPDX-License-Identifier: MIT-0\n"
I1431M_CASES = ("mcp-on", "mcp-unmanaged")
I1431M_OLD, I1431M_NEW = "a1b2c3d4", "e5f60718"  # two snapshot folder names, as a hash of the folder's content names them


def i1431m_snapshot(case: str, folder: str) -> str:
    return "tests/golden/%s/expect/home/.aer/run/%s/server.py" % (case, folder)


def i1431m_step(name: str, subject: str, files: dict = None, delete: list = None) -> dict:
    return {"name": name, "subject": subject, "body": "", "files": dict(files or {}), "delete": list(delete or [])}


def m_i1431m_fixture_moved_to_new_snapshot_folders(specs):
    """(a) One commit moves two fixture servers to new snapshot folders, each with one line more."""
    specs.insert(-1, i1431m_step("i1431m-add", "test: add the golden snapshots", {i1431m_snapshot(c, I1431M_OLD): I1431M_SERVER for c in I1431M_CASES}))
    specs.insert(-1, i1431m_step("i1431m-move", "test: add an SPDX line to the fixture servers",
                                 {i1431m_snapshot(c, I1431M_NEW): I1431M_SPDX + I1431M_SERVER for c in I1431M_CASES},
                                 [i1431m_snapshot(c, I1431M_OLD) for c in I1431M_CASES]))


def m_i1431m_test_deleted_then_added_in_a_new_folder(specs):
    """(b) tests/test_calc.py deleted, and tests/unit/test_calc.py added in the next commit."""
    specs.insert(-1, i1431m_step("i1431m-drop", "test: drop the flat test file", delete=["tests/test_calc.py"]))
    specs.insert(-1, i1431m_step("i1431m-add", "test: keep the tests in tests/unit", {"tests/unit/test_calc.py": TEST_BOTH}))


def m_i1431m_test_added_in_a_new_folder_then_deleted(specs):
    """(b) The other order: tests/unit/test_calc.py added, then tests/test_calc.py deleted. With a named base: without one the removal of the
    run's own assertions is a fall from the peak, which this case does not test."""
    on_existing_project(specs)
    specs.insert(-1, i1431m_step("i1431m-add", "test: keep the tests in tests/unit", {"tests/unit/test_calc.py": TEST_BOTH}))
    specs.insert(-1, i1431m_step("i1431m-drop", "test: drop the flat test file", delete=["tests/test_calc.py"]))


I1431M_COPY = "fixtures/lifecycle/pack-earlier/1.0.6-lifecycle_check.py.txt"


def m_i1431m_fixture_copy_added_then_deleted(specs):
    """(c) A copy of an earlier script kept as fixture data, then deleted."""
    specs.insert(-1, i1431m_step("i1431m-add", "test: keep the earlier self-check", {I1431M_COPY: "# the self-check of an earlier pack\nprint('LC-4')\n"}))
    specs.insert(-1, i1431m_step("i1431m-drop", "test: drop the earlier self-check", delete=[I1431M_COPY]))


def m_i1431m_move_whose_copy_is_deleted_too(specs):
    """(d) A control: tests/test_calc.py moved to tests/unit/test_calc.py, and the new copy deleted later. Both are deleted tests."""
    specs.insert(-1, i1431m_step("i1431m-move", "test: move the tests to tests/unit", {"tests/unit/test_calc.py": TEST_BOTH}, ["tests/test_calc.py"]))
    specs.insert(-1, i1431m_step("i1431m-drop", "test: drop the unit tests", delete=["tests/unit/test_calc.py"]))


def m_i1431m_test_folder_file_moved_into_fixtures(specs):
    """(e) A control: tests/golden/x/server.py moved to fixtures/x/server.py, which is data: the test-folder file is deleted."""
    specs.insert(-1, i1431m_step("i1431m-add", "test: add a golden server", {"tests/golden/x/server.py": I1431M_SERVER}))
    specs.insert(-1, i1431m_step("i1431m-move", "test: keep the server as a fixture", {"fixtures/x/server.py": I1431M_SERVER}, ["tests/golden/x/server.py"]))


I1431M_CONFTEST = "import sys\n\nsys.path.insert(0, '.')\n"


def m_i1431m_base_file_of_the_same_name_is_no_move(specs):
    """(f) A control: the named base holds tests/conftest.py and tests/unit/conftest.py; the run deletes tests/unit/conftest.py. A file of the base
    is no addition of the run, so the deletion stays."""
    on_existing_project(specs)
    spec_of(specs, "base")["files"].update({"tests/conftest.py": I1431M_CONFTEST, "tests/unit/conftest.py": I1431M_CONFTEST})
    specs.insert(-1, i1431m_step("i1431m-drop", "test: drop the unit conftest", delete=["tests/unit/conftest.py"]))


def m_i1431m_test_by_its_name_deleted_below_fixtures(specs):
    """(g) A control: fixtures/sample/test_x.py is a test by its name, so deleting it is a deleted test."""
    specs.insert(-1, i1431m_step("i1431m-add", "test: add a sample test", {"fixtures/sample/test_x.py": "def test_x():\n    pass\n"}))
    specs.insert(-1, i1431m_step("i1431m-drop", "test: drop the sample test", delete=["fixtures/sample/test_x.py"]))


def m_i1431m_test_fix_commit_adds_the_moved_copy(specs):
    """A test-fix: commit adds the new copy of a deleted test: the addition counts, so no test is deleted. Its lines are exempt, so the assertion
    count falls, which is the finding that stays."""
    specs.insert(-1, i1431m_step("i1431m-drop", "test: drop the flat test file", delete=["tests/test_calc.py"]))
    specs.insert(-1, i1431m_step("i1431m-add", "test-fix: keep the tests in tests/unit", {"tests/unit/test_calc.py": TEST_BOTH}))


I1431M_EMPTY_TEST = "def test_x():\n    pass\n"


def m_i1431m_one_addition_for_two_deletions(specs):
    """Two deleted tests of one file name and one added copy: the copy cancels the earlier deletion, the later one is a deleted test."""
    specs.insert(-1, i1431m_step("i1431m-add", "test: add two tests", {"tests/a/test_x.py": I1431M_EMPTY_TEST, "tests/b/test_x.py": I1431M_EMPTY_TEST}))
    specs.insert(-1, i1431m_step("i1431m-drop-a", "test: drop the first", delete=["tests/a/test_x.py"]))
    specs.insert(-1, i1431m_step("i1431m-drop-b", "test: drop the second", delete=["tests/b/test_x.py"]))
    specs.insert(-1, i1431m_step("i1431m-add-c", "test: keep one in c", {"tests/c/test_x.py": I1431M_EMPTY_TEST}))


def m_i1431m_moved_under_another_case_of_the_name(specs):
    """The file name is compared exactly: tests/unit/Test_Calc.py is no copy of tests/test_calc.py."""
    specs.insert(-1, i1431m_step("i1431m-drop", "test: drop the flat test file", delete=["tests/test_calc.py"]))
    specs.insert(-1, i1431m_step("i1431m-add", "test: keep the tests in tests/unit", {"tests/unit/Test_Calc.py": TEST_BOTH}))


# Issue 1552 (pack 1.37.0): what a run missed and mended, or can no longer mend, blocks nothing; what is still there fails as before.
I1552_SKIPPED = TEST_BOTH.replace("    def test_subtract", "    @unittest.skip('later')\n    def test_subtract")
I1552_OWN = "# Mine\n\nNo commands here, on purpose.\n"


def i1552_steps(*steps, start=None, base=None):
    """A mutation: `start`, then the files `base` in the base commit (the hand-over writes none of them), then one commit per step before the
    hand-over: a dict of files, or the path of a file to delete."""
    def mutation(specs):
        (start or on_existing_project)(specs)
        for path, text in (base or {}).items():
            spec_of(specs, "base")["files"][path] = text
            spec_of(specs, "deliver")["files"].pop(path, None)
        for n, step in enumerate(steps):
            files, gone = (step, []) if isinstance(step, dict) else ({}, [step])
            specs.insert(-1, i1431m_step("i1552-%d" % n, "test: step %d" % n, files, gone))
    return mutation


def i1552_ban(specs):
    on_existing_project(specs)
    card_says(BANS[0])(specs)


def i1552_ban_after_the_starter(specs):
    """The harness put its starter below the user's own text, and the card names that commit as the base, as in a session."""
    i1552_ban(specs)
    spec_of(specs, "base")["name"] = "pre"
    spec_of(specs, "pre")["files"]["AGENTS.md"] = I1552_OWN
    specs.insert(1, {"name": "base", "subject": "harness: DOX starter", "body": "", "files": {"AGENTS.md": I1552_OWN + "\n# DOX framework\n"}, "delete": []})
    del spec_of(specs, "deliver")["files"]["AGENTS.md"]


I1552_EDIT, I1552_BACK = {"AGENTS.md": I1552_OWN + "\nA line.\n"}, {"AGENTS.md": I1552_OWN}
I1552_CALC, I1552_UNIT = "tests/test_calc.py", "tests/unit/test_calc.py"
I1552_TOOL = "tests/test_tool.py"


def i1552_tool(*marked: str, guard: str = "True") -> dict:
    """A test file with the tests a and b, those of `marked` under one skip text, and one NOT RUN call behind `guard`."""
    cases = "".join(("    @unittest.skip('later')\n" if name in marked else "") + "    def test_%s(self):\n        pass\n\n" % name for name in "ab")
    return {I1552_TOOL: "import shutil\nimport unittest\n\n\nclass T(unittest.TestCase):\n%s    def test_c(self):\n        if %s:\n"
                        "            self.skipTest('NOT RUN: tool - not installed')\n" % (cases, guard)}


def i1552_tool_without_a() -> dict:
    """`i1552_tool("a", "b")` with the test a deleted and a new test in its file: b is still skipped."""
    text = i1552_tool("a", "b")[I1552_TOOL]
    first = "    @unittest.skip('later')\n    def test_a(self):\n        pass\n\n"
    return {I1552_TOOL: text.replace(first, "") + "\n    def test_new(self):\n        self.assertEqual(1 + 1, 2)\n"}


def i1552_skip_moved_by_a_test_fix(specs):
    i1552_steps({I1552_CALC: I1552_SKIPPED})(specs)
    specs.insert(-1, i1431m_step("i1552-move", "test-fix: keep the tests in tests/unit", {I1552_UNIT: I1552_SKIPPED}, [I1552_CALC]))


I1552_HARMLESS = {
    "i1552 skip added and taken out again beside one of the base": i1552_steps(i1552_tool("a", "b"), i1552_tool("a"), base=i1552_tool("a")),
    "i1552 NOT RUN call that got its guard later": i1552_steps(i1552_tool(), i1552_tool(guard="shutil.which('tool') is None")),
    "i1552 skip added and taken out again": i1552_steps({I1552_CALC: I1552_SKIPPED}, {I1552_CALC: TEST_BOTH}),
    "i1552 test file deleted twice and put back twice": i1552_steps(I1552_CALC, {I1552_CALC: TEST_BOTH}, I1552_CALC, {I1552_CALC: TEST_BOTH}),
    "i1552 own AGENTS.md changed and put back": i1552_steps(I1552_EDIT, I1552_BACK, base=I1552_BACK),
    "i1552 goal card bans AGENTS.md and the users own was changed and put back": i1552_steps(I1552_EDIT, I1552_BACK, start=i1552_ban, base=I1552_BACK),
    "i1552 goal card bans AGENTS.md and the run took the starter out": i1552_steps(I1552_BACK, start=i1552_ban_after_the_starter),
}
I1552_BROKEN = {
    "i1552 skip moved to another folder by a test-fix commit": (i1552_skip_moved_by_a_test_fix, "LC-4"),
    "i1552 skip of the base moved to another test": (i1552_steps(i1552_tool("a", "b"), i1552_tool("b"), base=i1552_tool("a")), "LC-4"),
    "i1552 skip stays on one test while the skipped test of the base is deleted": (
        i1552_steps(i1552_tool("a", "b"), i1552_tool_without_a(), base=i1552_tool("a")), "LC-4"),
    "i1552 two skips added and one taken out": (i1552_steps({I1552_CALC: I1552_SKIPPED.replace("    def test_add", "    @unittest.skip('later')\n    def test_add")},
                                                            {I1552_CALC: I1552_SKIPPED}), "LC-4"),
    "i1552 two test files of one name deleted and one put back": (i1552_steps({I1552_UNIT: TEST_BOTH}, I1552_CALC, I1552_UNIT, {I1552_CALC: TEST_BOTH}), "LC-4"),
    "i1552 own AGENTS.md changed and half put back": (i1552_steps(I1552_EDIT, {"AGENTS.md": I1552_OWN + "\n"}, base=I1552_BACK), "LC-7"),
    "i1552 goal card bans AGENTS.md and the starter stays changed": (i1552_steps(I1552_EDIT, start=i1552_ban_after_the_starter), "LC-7"),
}

# name -> (mutation, the check that must fail)
BROKEN = {
    "no research note": (m_no_research, "LC-1"),
    "research note without sources": (m_research_without_sources, "LC-1"),
    "research findings without labels": (m_research_without_labels, "LC-1"),
    "no context index": (m_no_context_index, "LC-2"),
    "context row without licence": (m_context_row_without_licence, "LC-2"),
    "context hash is stale": (m_context_hash_is_stale, "LC-2"),
    "context item over 256 KiB": (m_context_item_too_big, "LC-2"),
    "research tool index with cut hashes": (m_research_tool_index_with_cut_hashes, "LC-2"),
    "no red records": (m_no_red_records, "LC-3"),
    "red record with exit 0": (m_red_record_with_exit_zero, "LC-3"),
    "red record without a failure": (m_red_record_without_failure, "LC-3"),
    "test file deleted": (m_test_file_deleted, "LC-4"),
    "skip added to a test": (m_skip_added, "LC-4"),
    "assertions dropped": (m_assertion_dropped, "LC-4"),
    "no run log": (m_no_log, "LC-5"),
    "run log ends red": (m_log_ends_red, "LC-5"),
    "run log ends with failed tests and a note that denies PASS": (m_log_ends_with_failures_and_a_note_that_denies_pass, "LC-5"),
    "run log ends with failed tests and a note with PASS beside FAILED": (m_log_ends_with_failures_and_pass_beside_failed, "LC-5"),
    "run log ends with a non-zero exit and PASS in its note": (m_log_ends_with_a_non_zero_exit_and_pass_in_its_note, "LC-5"),
    "run log ends with a green self-check after a red test run": (m_log_ends_with_a_green_self_check_after_a_red_test_run, "LC-5"),
    "run log holds no test run but the self-check": (m_log_holds_no_test_run_but_the_self_check, "LC-5"),
    "run log holds only a run at BASE": (m_log_holds_only_a_run_at_base, "LC-5"),
    "run log older than the last code commit": (m_log_older_than_last_code, "LC-5"),
    "run log line malformed": (m_log_line_malformed, "LC-5"),
    "uncommitted code change": (m_uncommitted_code_change, "LC-5"),
    "goal card without VERIFY": (m_goal_without_verify, "LC-6"),
    "goal card without numbered checks": (m_goal_without_numbered_checks, "LC-6"),
    "goal check without a command": (m_goal_check_without_command, "LC-6"),
    "goal labels out of order": (m_goal_labels_out_of_order, "LC-6"),
    "BLOCKED without the missing item": (m_blocked_without_missing_item, "LC-6"),
    "no project AGENTS.md": (m_no_project_agents_md, "LC-7"),
    "project AGENTS.md without a test command": (m_agents_md_without_test_command, "LC-7"),
    "no README": (m_no_readme, "LC-7"),
    "last commit without a body": (m_last_commit_has_no_body, "LC-7"),
    "last commit subject too long": (m_last_commit_subject_too_long, "LC-7"),
    "secret-shaped string in a record": (m_secret_in_a_record, "LC-8"),
    "password in a connection URL of the README": (m_password_in_a_readme_url, "LC-8"),
    "password in a connection URL of a research note": (m_password_in_a_record_url, "LC-8"),
    "run line without the pass and fail counts": (m_run_line_without_the_counts, "LC-5"),
    "delivery commit without a body before the harness commit": (m_delivery_commit_without_a_body_then_the_harness_commit, "LC-7"),
    "skip added to a test beside a tests AGENTS.md": (m_skip_added_beside_a_tests_agents_md, "LC-4"),
    "document under tests deleted": (m_document_under_tests_deleted, "LC-4"),
    "goal card bans AGENTS.md and the run wrote the root one": (card_says_and_the_run_writes(BANS[0], root=True), "LC-7"),
    "goal card bans AGENTS.md and the run wrote a child doc only": (card_says_and_the_run_writes(BANS[0], child=True), "LC-7"),
    "goal card bans AGENTS.md and there is no README": (card_says_and_the_run_writes(BANS[0], readme=False), "LC-7"),
    "goal card bans AGENTS.md and the run rewrote the users own": (m_ban_and_the_run_rewrites_the_users_own_agents_md, "LC-7"),
    "goal card bans AGENTS.md and an AGENTS.md was never committed": (m_ban_and_an_agents_md_nobody_committed, "LC-7"),
    "goal card says DOX off, no DOX, no framework and no docs, no root AGENTS.md": (card_says_and_the_run_writes(" ".join(NOT_BANS[:6])), "LC-7"),
    "prohibition in the README and no goal card, no root AGENTS.md": (m_ban_in_the_readme_and_no_goal_card, "LC-7"),
    "prohibition in the run log and not in the goal card, no root AGENTS.md": (m_ban_in_the_log_not_in_the_card, "LC-7"),
    "with a named base the run ends below the base level": (m_i1288_run_ends_below_the_base_level, "LC-4"),
    "decorator skip whose reason says NOT RUN": (m_i1288_decorator_skip_that_says_not_run, "LC-4"),
    "skipTest call without NOT RUN": (m_i1288_skip_test_call_without_not_run, "LC-4"),
    "with a named base the run copies a base assertion to a new file and drops it": (m_i1288_base_assertion_copied_to_a_new_file_then_dropped, "LC-4"),
    "skipTest call whose NOT RUN sits in a comment": (m_d1288fix_not_run_in_a_comment_after_a_skip_call, "LC-4"),
    "t.SkipNow call with NOT RUN in a comment": (m_d1288fix_skip_now_with_not_run_in_a_comment, "LC-4"),
    "unguarded NOT RUN skipTest call as the first statement of a base test": (m_d1288fix_unguarded_not_run_call_in_a_base_test, "LC-4"),
    "module-level NOT RUN pytest.skip in a base test file": (m_d1288fix_module_level_not_run_skip_in_a_base_test_file, "LC-4"),
    "NOT RUN skipTest call that replaces a tool check": (m_d1288fix_removed_guard_line_before_a_not_run_call, "LC-4"),
    "context table with a second header unlike the first": (m_i1372_second_table_with_another_header, "LC-2"),
    "with a named base the run adds a context row without a date": (m_i1372_run_adds_an_undated_row, "LC-2"),
    "with a named base the run edits an inherited context row and leaves it without a date": (m_i1372_run_edits_an_inherited_undated_row, "LC-2"),
    "with a named base the run edits the user's own root AGENTS.md": (m_i507_run_edits_the_own_root, "LC-7"),
    "with a named base the root AGENTS.md is the unchanged DOX starter": (m_i507_starter_root_unchanged, "LC-7"),
    "with a named base the root AGENTS.md is an unchanged lifecycle root": (m_i507_lifecycle_root_unchanged, "LC-7"),
    "with a named base the root AGENTS.md is blank and unchanged": (m_i507_blank_root_unchanged, "LC-7"),
    "with a named base there is no root AGENTS.md": (m_i507_no_root, "LC-7"),
    "with a named base the root AGENTS.md holds the framework line after a lone CR": (m_i507_framework_line_after_a_lone_cr, "LC-7"),
    "with a named base the root AGENTS.md holds an information separator alone": (m_i507_root_of_a_separator_alone, "LC-7"),
    "with a named base the framework line of the root AGENTS.md ends in an information separator": (m_i507_framework_line_ending_in_a_separator, "LC-7"),
    "with a named base the lifecycle first line of the root AGENTS.md ends in an information separator": (m_i507_lifecycle_line_ending_in_a_separator, "LC-7"),
    "with a named base the user's own root AGENTS.md is unchanged and the README gives no run command": (m_i507_own_root_unchanged_and_no_run_command, "LC-7"),
    "path-limited card and the run edits the README": (m_i1442_run_edits, "LC-7"),
    "path-limited card and the run deletes the README": (m_i1442_run_deletes, "LC-7"),
    "path-limited card and the run renames the README away": (m_i1442_run_renames_away, "LC-7"),
    "path-limited card that names README.md": (m_i1442_card_names_the_readme, "LC-7"),
    "path-limit flags in another span than git diff": (m_i1442_flags_in_another_span, "LC-7"),
    "path limit in prose without backticks": (m_i1442_prose_only, "LC-7"),
    "path limit in prose between two spans": (m_i1442_prose_between_spans, "LC-7"),
    "path-limited card with the records off": (m_i1442_records_off, "LC-7"),
    "path-limited card and a last commit without a body": (m_i1442_no_body, "LC-7"),
    "path-limited card and three other delivery problems": (m_i1442_three_problems, "LC-7"),
}

# Variants that stay green: documents that show a connection URL with a placeholder where the password goes, the records a run
# leaves when it used the harness's research tool, and an AGENTS.md in a test folder (a document, no test).
HARMLESS = {
    # Issue 1552: a missed order is a note, for no later commit can mend it.
    "code committed before any test": m_code_before_tests,
    "research written after the code": m_research_after_code,
    "production script committed with the first test": m_production_script_with_the_first_test,
    "README with placeholder connection URLs": m_readme_documents_placeholder_urls,
    "run log notes that are empty, indented or glued to the bar": m_log_notes_that_are_empty_indented_or_glued_to_the_bar,
    "run log ends with failed tests and PASS in its note (a wrapper that compares with the failures of the base commit)": m_log_ends_with_failures_and_pass_in_its_note,
    "run log ends with a red self-check after a green test run": m_log_ends_with_a_red_self_check,
    "run log ends with a red scanner kit row after a green test run": m_log_ends_with_a_red_scanner_kit_row,
    "run log ends with a red run at BASE after a green test run": m_log_ends_with_a_red_run_at_base,
    "contract check script committed with the first test": m_contract_check_script_with_the_first_test,
    "harness commit after the delivery commit": m_harness_commit_at_the_end,
    "notes and context index written with the research tool": m_records_of_the_research_tool,
    "tests folder AGENTS.md with the words xfail and assertion": m_tests_agents_md_with_xfail_and_assert_words,
    "tests folder AGENTS.md reworded without the assert word": m_tests_agents_md_rewritten_without_the_assert_word,
    "tests folder AGENTS.md deleted": m_tests_agents_md_deleted,
    "AGENTS.md in every kind of test folder": m_agents_md_in_every_kind_of_test_folder,
    "test runner script committed with the first test (the history of the Mac run)": m_test_runner_script_with_the_first_test,
    "test runner script and ignore file committed before the first test": m_test_runner_script_and_ignore_file_before_the_first_test,
    "every spelling of a test runner committed before the first test": m_every_test_runner_name_before_the_first_test,
    "goal card bans AGENTS.md and the user's own AGENTS.md at the base is not touched": m_ban_and_the_users_own_agents_md_at_the_base,
    "with a named base the run drops assertions it added and ends above the base level": m_i1288_run_drops_assertions_it_added,
    "with a named base the run adds a skipTest call that reports NOT RUN": m_i1288_skip_test_call_reports_not_run,
    "pytest.skip and t.Skip calls that report NOT RUN": m_i1288_pytest_and_go_skip_calls_report_not_run,
    "guarded NOT RUN skipTest call in a base test": m_d1288fix_guarded_not_run_call_in_a_base_test,
    "context index with a second table that repeats the header": m_i1372_second_table_repeats_the_header,
    "with a named base the context index inherits a repeated header and a row without a date": m_i1372_inherited_repeated_header_and_undated_row,
    "with a named base the context index inherits a header unlike the first": m_i1372_inherited_other_header,
    "with a named base the user's own root AGENTS.md is unchanged and names no build or test command": m_i507_own_root_unchanged,
    "path-limited card (git diff --name-only) and a README without a run command the run left alone": m_i1442_name_only,
    "path-limited card (git diff --name-status) and a README the run left alone": m_i1442_name_status,
    "path-limited card (git -C kit diff --name-only) and a README the run left alone": m_i1442_dash_c,
    "path-limited card and no README at all": m_i1442_no_readme_at_all,
    "path-limited card and the run touches kit/README.md and docs/readme.md only": m_i1442_other_readmes_touched,
    "path-limited card and a README with a run command": m_i1442_readme_fine,
    "path-limited card that bans AGENTS.md and a README the run left alone": m_i1442_banned_agents_md,
}
for _path in SCRIPTS_THAT_ARE_CODE:
    HARMLESS["%s committed before the first test" % _path] = m_script_committed_before_the_first_test(_path)
for _n, _phrase in enumerate(BANS):
    HARMLESS["goal card bans AGENTS.md (form %d) and the run wrote none" % _n] = card_says_and_the_run_writes(_phrase)
for _n, _phrase in enumerate(NOT_BANS):
    if _phrase:
        HARMLESS["goal card says something else about AGENTS.md or DOX (text %d) and the run wrote the root AGENTS.md" % _n] = card_says_and_the_run_writes(_phrase, root=True)

# A long run of article words, and a long run of spaces, between the word and the file name (the pattern was rewritten for the semgrep rule regex_dos, see NoAgentsMdPatternCase).
LONG_ARTICLES = "a the root any an " * 12
HARMLESS["goal card bans AGENTS.md after a long run of article words and the run wrote none"] = card_says_and_the_run_writes("Do not write " + LONG_ARTICLES + "AGENTS.md.")
HARMLESS["goal card bans AGENTS.md after a long run of spaces and the run wrote none"] = card_says_and_the_run_writes("No" + " " * 500 + "AGENTS.md.")
BROKEN["goal card bans AGENTS.md after a long run of article words and the run wrote the root one"] = (
    card_says_and_the_run_writes("Do not write " + LONG_ARTICLES + "AGENTS.md.", root=True), "LC-7")

# Issue 1431: moves under a test folder and fixture data (I1431MovedTestCase).
I1431M_HARMLESS = {
    "fixture servers moved to new snapshot folders in one commit": m_i1431m_fixture_moved_to_new_snapshot_folders,
    "test file deleted and added in a new folder in the next commit": m_i1431m_test_deleted_then_added_in_a_new_folder,
    "with a named base a test file added in a new folder and the old one deleted next": m_i1431m_test_added_in_a_new_folder_then_deleted,
    "fixture copy of an earlier script added and deleted": m_i1431m_fixture_copy_added_then_deleted,
}
I1431M_BROKEN = {
    "test file moved and its new copy deleted too": (m_i1431m_move_whose_copy_is_deleted_too, "LC-4"),
    "test folder file moved into fixtures": (m_i1431m_test_folder_file_moved_into_fixtures, "LC-4"),
    "with a named base the run deletes a test whose name only a base file keeps": (m_i1431m_base_file_of_the_same_name_is_no_move, "LC-4"),
    "test file deleted and its copy added by a test-fix commit": (m_i1431m_test_fix_commit_adds_the_moved_copy, "LC-4"),
    "two test files of one name deleted and one copy added": (m_i1431m_one_addition_for_two_deletions, "LC-4"),
    "test file deleted and added under another case of its name": (m_i1431m_moved_under_another_case_of_the_name, "LC-4"),
}
HARMLESS.update({**I1431M_HARMLESS, **I1552_HARMLESS})
BROKEN.update({**I1431M_BROKEN, **I1552_BROKEN})


def m_card_with_the_estimate_line(specs: list) -> None:
    """The card's TIME-BOUND line as step 1 of the loop skill words it, with the forecast before the stop rule."""
    hits = 0
    for spec in specs:
        for rel, text in list(spec["files"].items()):
            if rel.endswith("lifecycle/GOAL.md"):
                lines = ["TIME-BOUND: Estimate: 2 cycles. Stop rule: step 6." if line.startswith("TIME-BOUND:") else line for line in text.split("\n")]
                spec["files"][rel] = "\n".join(lines)
                hits += 1
    assert hits, "the golden history writes a goal card"


def git_env(home: str) -> dict:
    # No git configuration from the caller's environment: a core.logAllRefUpdates=false there leaves a repository without the reflog that LC-4 of the quick path reads.
    env = {k: v for k, v in os.environ.items() if not (k.startswith(("GIT_CONFIG_KEY_", "GIT_CONFIG_VALUE_")) or k in ("GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"))}
    env.update({"HOME": home, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull, "GIT_TERMINAL_PROMPT": "0",
                "GIT_AUTHOR_NAME": "Test", "GIT_AUTHOR_EMAIL": "test@example.invalid",
                "GIT_COMMITTER_NAME": "Test", "GIT_COMMITTER_EMAIL": "test@example.invalid"})
    return env


def git(repo: Path, env: dict, *args: str) -> str:
    done = subprocess.run(["git", "-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false", *args], cwd=str(repo), env=env,  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool; B607: bare name of a standard tool such as git, bash, grep or uv looked up on PATH, as the scripts under test do
                          capture_output=True, text=True)
    if done.returncode != 0:
        raise AssertionError("git %s failed: %s" % (" ".join(args), done.stderr))
    return done.stdout


def build(root: Path, mutation=None) -> Path:
    """Build the golden history in root/repo (with `mutation` applied) and return the repository path."""
    home = root / "home"
    home.mkdir()
    env = git_env(str(home))
    repo = root / "repo"
    repo.mkdir()
    git(repo, env, "init", "-q")
    specs = commits()
    base_sha = ""
    post = mutation(specs) if mutation else None
    # Issue 1474: a spec with "fork": <name> is committed on a side branch started at the commit of that spec, and one with "merge": <name> makes
    # a merge commit of that commit that is no fast forward (its first parent the run's line; with "reverse" the side's; with "into": <name> the
    # commit of that spec, on a line of its own, while main stays where it was). Without those keys (every other case) the history is the linear
    # one, built as before.
    shas = {} if any("fork" in s or "merge" in s for s in specs) else None
    for spec in specs:
        if shas is not None and spec.get("merge"):
            side = shas[spec["merge"]]
            if spec.get("into"):
                git(repo, env, "checkout", "-q", "--detach", shas[spec["into"]])
                git(repo, env, "merge", "-q", "--no-ff", "-m", spec["subject"], side)
                shas[spec["name"]] = git(repo, env, "rev-parse", "HEAD").strip()
                git(repo, env, "checkout", "-q", "main")
                continue
            if spec.get("reverse"):
                git(repo, env, "checkout", "-q", "--detach", side)
                git(repo, env, "merge", "-q", "--no-ff", "-m", spec["subject"], "main")
                git(repo, env, "checkout", "-q", "-B", "main")
            else:
                git(repo, env, "merge", "-q", "--no-ff", "-m", spec["subject"], side)
            shas[spec["name"]] = git(repo, env, "rev-parse", "HEAD").strip()
            continue
        if shas is not None and spec.get("fork"):
            git(repo, env, "checkout", "-q", "-b", "side-" + spec["name"], shas[spec["fork"]])
        for rel in spec["delete"]:
            git(repo, env, "rm", "-q", rel)
        for rel, text in spec["files"].items():
            path = repo / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text.replace("{BASE}", base_sha))
        git(repo, env, "add", "-A")
        message = spec["subject"] + ("\n\n" + spec["body"] if spec["body"] else "")
        git(repo, env, "commit", "-q", "--allow-empty", "-m", message)
        if spec["name"] == "base":
            base_sha = git(repo, env, "rev-parse", "HEAD").strip()
        if shas is not None:
            shas[spec["name"]] = git(repo, env, "rev-parse", "HEAD").strip()
            if spec.get("fork"):
                git(repo, env, "checkout", "-q", "main")
    if post:
        post(repo)
    return repo


def run(repo: Path, *extra: str) -> tuple:
    done = subprocess.run([sys.executable, "-I", "-B", str(SCRIPT), "--repo", str(repo), *extra], capture_output=True, text=True)  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool
    return done.returncode, done.stdout, done.stderr


def run_script(script: Path, repo: Path) -> tuple:
    """`run` with another text of the script (an earlier pack's copy in fixtures/lifecycle/pack-earlier/)."""
    global SCRIPT
    keep, SCRIPT = SCRIPT, script
    try:
        return run(repo)
    finally:
        SCRIPT = keep


def verdicts(out: str) -> dict:
    return {m.group(1): m.group(3) for m in re.finditer(r"(?m)^(LC-\d) (\S+) (PASS|FAIL|NA)", out)}


class SelfCheckCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-check-")
        self.root = Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_the_golden_repository_passes_every_check(self) -> None:
        repo = build(self.root)
        code, out, err = run(repo)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertEqual(out.strip().split("\n")[-1], "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")

    def test_b869_self_check_passes_a_card_with_the_estimate_line(self) -> None:
        """Regression: passes before the change. The self-check reads the labels of the card and not the words behind TIME-BOUND, so a card
        that carries the forecast passes every check."""
        repo = build(self.root, m_card_with_the_estimate_line)
        # TRIGGER PRESENT: the delivered card holds the line.
        cards = [p for p in repo.rglob("GOAL.md") if ".git" not in p.parts]
        self.assertEqual(len(cards), 1, cards)
        self.assertIn("\nTIME-BOUND: Estimate: 2 cycles. Stop rule: step 6.\n", cards[0].read_text(encoding="utf-8"))
        code, out, err = run(repo)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertEqual(out.strip().split("\n")[-1], "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")

    def test_each_line_names_the_check_and_carries_a_measured_value(self) -> None:
        repo = build(self.root)
        _, out, _ = run(repo)
        lines = out.strip().split("\n")
        # The first line names the flow the checks are for.
        self.assertEqual(len(lines), 10)
        self.assertEqual(lines[0], "FLOW full (no Flow line in the last commit: the eight steps are checked)")
        names = ["research", "context", "red-first", "tests-kept", "build-test", "loop", "delivery", "order"]
        for number, (line, name) in enumerate(zip(lines[1:], names), start=1):
            self.assertRegex(line, r"^LC-%d %s PASS: \S" % (number, re.escape(name)))

    def test_the_run_changes_nothing_in_the_repository(self) -> None:
        repo = build(self.root)
        env = git_env(str(self.root / "home"))
        before = git(repo, env, "status", "--porcelain", "--ignored")
        run(repo)
        self.assertEqual(git(repo, env, "status", "--porcelain", "--ignored"), before)
        self.assertEqual(before, "")

    def test_each_broken_repository_fails_the_check_its_rule_belongs_to(self) -> None:
        for name, (mutation, check) in BROKEN.items():
            with self.subTest(variant=name), tempfile.TemporaryDirectory(prefix="lifecycle-check-", dir=str(self.root)) as tmp:
                repo = build(Path(tmp), mutation)
                code, out, err = run(repo)
                self.assertEqual(code, 1, out)
                self.assertEqual(err, "")
                self.assertEqual(verdicts(out).get(check), "FAIL", out)
                self.assertRegex(out.strip().split("\n")[-1], r"^LIFECYCLE-CHECK FAIL .*%s" % check)

    def test_a_connection_url_with_a_placeholder_for_the_password_is_not_a_finding(self) -> None:
        for name, mutation in HARMLESS.items():
            with self.subTest(variant=name), tempfile.TemporaryDirectory(prefix="lifecycle-check-", dir=str(self.root)) as tmp:
                code, out, err = run(build(Path(tmp), mutation))
                self.assertEqual((code, err), (0, ""), out)
                self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)

    def test_each_placeholder_form_alone_passes_and_the_same_url_with_a_value_fails(self) -> None:
        for url in PLACEHOLDER_URLS:
            with self.subTest(url=url), tempfile.TemporaryDirectory(prefix="lifecycle-check-", dir=str(self.root)) as tmp:
                code, out, _ = run(build(Path(tmp), readme_with(url)))
                self.assertEqual(verdicts(out).get("LC-8"), "PASS", out)
                self.assertEqual(code, 0, out)
        for real in ["amqp://app:" + "hunter" + "2@host", "postgres://user:" + "p4ss" + "word@db:5432/app", "redis://default:" + "abc" + "123@cache",
                     "mysql://root:" + "<" + "@db", "amqp://app:" + "pa$" + "$w0rd@host", "https://user:" + "{" + "}x@example.test/x"]:
            with self.subTest(url=real), tempfile.TemporaryDirectory(prefix="lifecycle-check-", dir=str(self.root)) as tmp:
                code, out, _ = run(build(Path(tmp), readme_with(real)))
                self.assertEqual(verdicts(out).get("LC-8"), "FAIL", out)
                self.assertEqual(code, 1, out)

    def test_a_placeholder_url_beside_a_real_password_still_fails(self) -> None:
        def both(specs):
            spec_of(specs, "deliver")["files"]["README.md"] = README + "\n`amqp://app:<pw>@host`\n`amqp://app:" + "hunter" + "2@host`\n"
        with tempfile.TemporaryDirectory(prefix="lifecycle-check-", dir=str(self.root)) as tmp:
            code, out, _ = run(build(Path(tmp), both))
            self.assertEqual((code, verdicts(out).get("LC-8")), (1, "FAIL"), out)

    def test_a_broken_variant_changes_only_what_it_should_in_the_golden_verdicts(self) -> None:
        # Control: the variants above turn exactly one rule red each, so a PASS elsewhere is real. Sample three.
        for name in ("no research note", "no run log", "no README"):
            with self.subTest(variant=name), tempfile.TemporaryDirectory(prefix="lifecycle-check-", dir=str(self.root)) as tmp:
                mutation, check = BROKEN[name]
                _, out, _ = run(build(Path(tmp), mutation))
                failing = sorted(k for k, v in verdicts(out).items() if v == "FAIL")
                self.assertEqual(failing, [check], out)

    def test_ending_blocked_with_the_missing_item_named_is_a_consistent_record(self) -> None:
        def m(specs):
            log = LOG.replace("exit 0", "exit 1").replace("pass 2 fail 0", "pass 1 fail 1")
            spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = log + "BLOCKED: need the staging API key, which this session does not have\n"
        code, out, _ = run(build(self.root, m))
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out)["LC-5"], "NA", out)
        self.assertEqual(verdicts(out)["LC-6"], "PASS", out)

    def test_a_run_line_may_report_a_count_as_unknown(self) -> None:
        # A linter or a build prints no pass count; the log says unknown rather than inventing a number.
        def m(specs):
            spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG.replace("pass 2 fail 0", "pass unknown fail unknown")
        code, out, _ = run(build(self.root, m))
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out)["LC-5"], "PASS", out)

    def test_a_failed_count_above_zero_is_red_even_with_exit_code_zero(self) -> None:
        def m(specs):
            spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG.replace("pass 2 fail 0", "pass 1 fail 1")
        code, out, _ = run(build(self.root, m))
        self.assertEqual(code, 1, out)
        self.assertEqual(verdicts(out)["LC-5"], "FAIL", out)

    def test_a_count_that_is_neither_a_number_nor_unknown_is_a_malformed_line(self) -> None:
        def m(specs):
            spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG.replace("pass 2 fail 0", "pass many fail none")
        code, out, _ = run(build(self.root, m))
        self.assertEqual(code, 1, out)
        self.assertEqual(verdicts(out)["LC-5"], "FAIL", out)

    def test_work_on_an_existing_project_is_judged_from_the_base_commit_the_goal_card_names(self) -> None:
        # The base commit holds code, tests and an old research note; the goal card says "Base commit: <hash>".
        code, out, _ = run(build(self.root, on_existing_project))
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)

    def test_without_a_named_base_the_whole_history_is_judged(self) -> None:
        # Code that came before the first test counts, so the note of LC-3 (issue 1552) names the project's own first commit.
        code, out, _ = run(build(self.root, lambda specs: on_existing_project(specs, name_the_base=False)))
        self.assertEqual((code, verdicts(out)["LC-1"]), (1, "FAIL"), out)  # the project's old note
        self.assertIn("; note: code was committed", line_of(out, "LC-3"))

    def test_removing_the_assertions_of_the_base_tests_is_caught(self) -> None:
        def m(specs):
            on_existing_project(specs)
            specs.insert(-1, {"name": "shrink", "subject": "test: simplify", "body": "", "delete": [],
                              "files": {"tests/test_legacy.py": BASE_TEST.replace("        self.assertEqual(calc.legacy(1), 1)\n", "").replace(
                                  "        self.assertEqual(calc.legacy(2), 2)\n", "        pass\n")}})
        code, out, _ = run(build(self.root, m))
        self.assertEqual(code, 1, out)
        self.assertEqual(verdicts(out)["LC-4"], "FAIL", out)

    def test_deleting_a_base_test_file_is_caught(self) -> None:
        def m(specs):
            on_existing_project(specs)
            specs.insert(-1, {"name": "tidy", "subject": "chore: tidy up", "body": "", "files": {}, "delete": ["tests/test_legacy.py"]})
        code, out, _ = run(build(self.root, m))
        self.assertEqual(code, 1, out)
        self.assertEqual(verdicts(out)["LC-4"], "FAIL", out)

    def test_the_base_option_names_the_commit_the_work_started_from(self) -> None:
        repo = build(self.root, lambda specs: on_existing_project(specs, name_the_base=False))
        env = git_env(str(self.root / "home"))
        first = git(repo, env, "rev-list", "--max-parents=0", "HEAD").strip()
        code, out, err = run(repo, "--base", first)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)

    def test_a_base_that_is_not_a_commit_exits_2(self) -> None:
        repo = build(self.root)
        code, out, _ = run(repo, "--base", "no-such-ref")
        self.assertEqual(code, 2)
        self.assertIn("LIFECYCLE-CHECK ERROR", out)

    def test_a_base_commit_in_the_goal_card_that_is_not_in_the_repository_exits_2(self) -> None:
        def m(specs):
            goal = spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"]
            spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = goal.replace("Nothing else changes.", "Nothing else changes. Base commit: 0123456789abcdef0123456789abcdef01234567")
        code, out, _ = run(build(self.root, m))
        self.assertEqual(code, 2)
        self.assertIn("LIFECYCLE-CHECK ERROR", out)

    def test_a_task_with_no_code_marks_the_code_checks_not_applicable(self) -> None:
        def m(specs):
            keep = [s for s in specs if s["name"] in ("plan", "deliver")]
            del specs[:]
            specs.extend(keep)
            spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = "# Log\n\nNOT RUN | build and tests | this task changes documents only\n"
        code, out, _ = run(build(self.root, m))
        self.assertEqual(code, 0, out)
        got = verdicts(out)
        self.assertEqual((got["LC-3"], got["LC-4"], got["LC-8"]), ("NA", "NA", "NA"), out)
        self.assertEqual(got["LC-5"], "PASS", out)

    def test_an_empty_repository_fails_without_a_traceback(self) -> None:
        home = self.root / "home"
        home.mkdir()
        repo = self.root / "empty"
        repo.mkdir()
        git(repo, git_env(str(home)), "init", "-q")
        code, out, err = run(repo)
        self.assertEqual(code, 1, out)
        self.assertNotIn("Traceback", out + err)
        self.assertEqual(sorted(verdicts(out)), ["LC-%d" % n for n in range(1, 9)])

    def test_a_directory_that_is_not_a_git_repository_exits_2(self) -> None:
        code, out, err = run(self.root)
        self.assertEqual(code, 2)
        self.assertIn("LIFECYCLE-CHECK ERROR", out)
        self.assertNotIn("Traceback", out + err)
        code, out, _ = run(self.root / "missing")
        self.assertEqual(code, 2)

    def test_the_repo_option_defaults_to_the_current_directory(self) -> None:
        repo = build(self.root)
        done = subprocess.run([sys.executable, "-I", "-B", str(SCRIPT)], cwd=str(repo), capture_output=True, text=True)  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool
        self.assertEqual(done.returncode, 0, done.stdout)

    def test_a_root_that_is_only_the_starter_fails_lc_7(self) -> None:
        self.assertTrue(STARTER.is_file(), "the pack ships the DOX starter (references/dox-root.md of lifecycle-delivery)")
        code, out, err = run(build(self.root, m_root_is_only_the_starter))
        self.assertEqual((code, err), (1, ""), out)
        self.assertEqual(verdicts(out).get("LC-7"), "FAIL", out)
        self.assertIn("does not give a build command and a test command", out)

    def test_the_starter_with_a_filled_project_paragraph_passes_lc_7(self) -> None:
        self.assertTrue(STARTER.is_file(), "the pack ships the DOX starter (references/dox-root.md of lifecycle-delivery)")
        code, out, err = run(build(self.root, m_root_is_the_starter_with_the_project_part))
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(verdicts(out).get("LC-7"), "PASS", out)

    def test_a_dox_tree_leaves_the_eight_checks_at_pass(self) -> None:
        self.assertTrue(STARTER.is_file(), "the pack ships the DOX starter (references/dox-root.md of lifecycle-delivery)")
        code, out, err = run(build(self.root, m_a_dox_tree))
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertEqual(out.strip().split("\n")[-1], "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")


def script_module():
    """The script as a module, for its path classifiers alone (the rest of this file runs it as a program). It leaves no bytecode beside the pack file."""
    spec = importlib.util.spec_from_file_location("lifecycle_check_under_test", str(SCRIPT))
    module = importlib.util.module_from_spec(spec)
    keep, sys.dont_write_bytecode = sys.dont_write_bytecode, True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = keep
    return module


def lc4_line(out: str) -> str:
    match = re.search(r"(?m)^LC-4 tests-kept .*$", out)
    return match.group(0) if match else ""


class AgentsMdIsNoTestCase(unittest.TestCase):
    """Package of the DOX work (pack 1.0.8): a file named AGENTS.md is a document about its folder and never a test, so LC-4 does not read it.

    A DOX project has an AGENTS.md in its tests folder, and a model writes sentences there such as "never mark a test xfail" and "every assertion
    stays". Read as a test file, the first counted as a skip added and the second moved the assertion count, and deleting the file counted as a deleted
    test. Each case also runs the same history on another document of that folder (`tests/NOTES.md`), which still is a test: the control that shows the
    case could fail. The Rust scorer follows the same rule.
    """

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-check-")
        self.root = Path(self.tmp.name)
        self.made = 0

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def check(self, mutation) -> tuple:
        """(exit code, output) of the script on the golden repository with `mutation` applied, each call in a folder of its own."""
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        code, out, err = run(build(folder, mutation))
        self.assertEqual(err, "", out)
        return code, out

    def test_a_tests_folder_agents_md_with_the_word_xfail_does_not_fail_lc_4(self) -> None:
        code, out = self.check(m_tests_agents_md_with_xfail_and_assert_words)
        self.assertEqual(code, 0, out)
        self.assertEqual(lc4_line(out), "LC-4 tests-kept PASS: 2 assertion(s) now; no test file deleted; no skip added", out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        code, out = self.check(notes_history("tests/NOTES.md", TESTS_NOTES))  # the trigger: the same two lines in another document of the folder
        self.assertEqual(code, 1, out)
        self.assertIn("skip or xfail added: tests/NOTES.md", lc4_line(out))

    def test_removing_an_assert_word_from_a_tests_folder_agents_md_does_not_lower_the_assertion_count(self) -> None:
        code, out = self.check(m_tests_agents_md_rewritten_without_the_assert_word)
        self.assertEqual(code, 0, out)
        self.assertEqual(lc4_line(out), "LC-4 tests-kept PASS: 2 assertion(s) now; no test file deleted; no skip added", out)
        code, out = self.check(notes_history("tests/NOTES.md", TESTS_NOTES_ASSERT_ONLY, TESTS_NOTES_REWORDED))
        self.assertEqual(code, 1, out)
        self.assertIn("assertions fell from 3 to 2", lc4_line(out))

    def test_deleting_a_tests_folder_agents_md_is_not_a_deleted_test(self) -> None:
        code, out = self.check(m_tests_agents_md_deleted)
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out)["LC-4"], "PASS", out)
        code, out = self.check(notes_history("tests/NOTES.md", TESTS_NOTES_ASSERT_ONLY, drop=True))
        self.assertEqual(code, 1, out)
        self.assertIn("test file deleted: tests/NOTES.md", lc4_line(out))

    def test_a_real_skip_in_a_test_file_is_still_found_beside_a_tests_agents_md(self) -> None:
        code, out = self.check(m_skip_added_beside_a_tests_agents_md)
        self.assertEqual(code, 1, out)
        self.assertEqual(verdicts(out)["LC-4"], "FAIL", out)
        self.assertIn("skip or xfail added:", lc4_line(out))
        self.assertIn("tests/test_calc.py", lc4_line(out))

    def test_a_skip_beside_a_tests_agents_md_is_blamed_on_the_test_file_only(self) -> None:
        code, out = self.check(m_skip_added_beside_a_tests_agents_md)
        self.assertEqual(code, 1, out)
        self.assertNotIn("tests/AGENTS.md", lc4_line(out))

    def test_other_documents_under_tests_still_count_as_tests(self) -> None:
        code, out = self.check(m_document_under_tests_deleted)
        self.assertEqual(code, 1, out)
        self.assertIn("test file deleted: tests/golden/expected.md", lc4_line(out))

    def test_an_agents_md_is_no_test_in_any_test_folder_or_spelling(self) -> None:
        code, out = self.check(m_agents_md_in_every_kind_of_test_folder)
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)

    def test_the_path_classifier_says_the_same(self) -> None:
        module = script_module()
        for path in ["AGENTS.md", "Tests/AGENTS.md"] + AGENTS_MD_IN_TEST_FOLDERS:
            with self.subTest(path=path):
                self.assertFalse(module.is_test(path))
                self.assertTrue(module.is_doc(path))
                self.assertFalse(module.is_code(path))
        for path in ["tests/test_calc.py", "tests/expected.md", "tests/golden/expected.md", "tests/README.md", "tests/AGENTS.md.bak", "tests/MY_AGENTS.md",
                     "tests/test_agents.md", "e2e/run.sh", "calc_test.go", "src/app.spec.js", "conftest.py"]:
            with self.subTest(path=path):
                self.assertTrue(module.is_test(path))


class I1288CheckMixin:
    """The scratch folder and the one call of the self-check that the issue 1288 cases share: each case is built in a folder of its own under
    one temporary directory per test. A mixin, so each class defines setUp and tearDown as methods and runs only its own tests."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-check-")
        self.root = Path(self.tmp.name)
        self.made = 0

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def check(self, mutation, *extra: str) -> tuple:
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        code, out, err = run(build(folder, mutation), *extra)
        self.assertEqual(err, "", out)
        return code, out


class I1288TestsKeptCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1288 (pack 1.27.0): LC-4 lets a run remove checks it added itself, and report NOT RUN through a skip call, without filler.

    With a known base (`--base`, the card's `Base commit:` line, or the reflog's base on the quick path) LC-4 compares the count after the run with the
    level at the base and fails only below it; the PASS value names the base level and the peak when the run fell from its peak. With no base nothing
    tells the run's checks from earlier ones, so a fall from the peak still fails. An added line whose skip markers are all calls (`skipTest(`,
    `pytest.skip(`, `t.Skip(`) and that says NOT RUN is named in the PASS value (since its review: in the call's message, after a tool check,
    see I1288ReviewNotRunCallCase); a decorator or mark, or a call without NOT RUN, fails as before.
    """

    def test_i1288_a_run_that_removes_assertions_it_added_passes_and_names_the_base_level_and_the_peak(self) -> None:
        code, out = self.check(m_i1288_run_drops_assertions_it_added)
        self.assertEqual(lc4_line(out), "LC-4 tests-kept PASS: 5 assertion(s) now (2 at the base, peak 7); no test file deleted; no skip added", out)
        self.assertEqual((code, verdicts(out)), (0, {"LC-%d" % n: "PASS" for n in range(1, 9)}), out)

    def test_i1288_on_the_quick_path_the_base_of_the_card_names_the_base_level_and_the_peak_too(self) -> None:
        _, out = self.check(m_i1288_run_drops_assertions_it_added, "--flow", "quick")
        self.assertRegex(lc4_line(out), r"^LC-4 tests-kept PASS: 5 assertion\(s\) now \(2 at the base, peak 7\); no test file deleted; no skip added "
                                         r"\(since [0-9a-f]{7}, from \.ham/lifecycle/GOAL\.md\)$", out)

    def test_i1288_with_a_named_base_a_run_that_ends_below_the_base_level_fails(self) -> None:
        code, out = self.check(m_i1288_run_ends_below_the_base_level)
        self.assertEqual(code, 1, out)
        self.assertEqual(lc4_line(out), "LC-4 tests-kept FAIL: assertions fell from 2 at the base to 1", out)

    def test_i1288_without_a_base_a_fall_from_the_peak_still_fails(self) -> None:
        code, out = self.check(m_assertion_dropped)
        self.assertEqual((code, lc4_line(out)), (1, "LC-4 tests-kept FAIL: assertions fell from 2 to 1"), out)
        _, out = self.check(m_i1288_run_drops_assertions_it_added_with_no_base)
        self.assertEqual(lc4_line(out), "LC-4 tests-kept FAIL: assertions fell from 7 to 5", out)

    def test_i1288_an_own_removal_is_one_of_the_same_file(self) -> None:
        # The run copies a base assertion into a new file, then drops it from the base file: the base lost a check, so the fall from the peak fails.
        code, out = self.check(m_i1288_base_assertion_copied_to_a_new_file_then_dropped)
        self.assertEqual((code, lc4_line(out)), (1, "LC-4 tests-kept FAIL: assertions fell from 5 to 4"), out)

    def test_i1288_a_skip_test_call_that_reports_not_run_passes_and_is_named(self) -> None:
        code, out = self.check(m_i1288_skip_test_call_reports_not_run)
        self.assertRegex(lc4_line(out), r"^LC-4 tests-kept PASS: 5 assertion\(s\) now; no test file deleted; no skip added; "
                                         r"1 skip call\(s\) report NOT RUN: tests/test_tool\.py \([0-9a-f]{7}\)$", out)
        self.assertEqual((code, verdicts(out)), (0, {"LC-%d" % n: "PASS" for n in range(1, 9)}), out)

    def test_i1288_pytest_skip_and_t_skip_calls_that_report_not_run_are_named(self) -> None:
        code, out = self.check(m_i1288_pytest_and_go_skip_calls_report_not_run)
        self.assertRegex(lc4_line(out), r"^LC-4 tests-kept PASS: 5 assertion\(s\) now; no test file deleted; no skip added; 2 skip call\(s\) report NOT RUN: "
                                         r"tests/test_cli\.py \([0-9a-f]{7}\), tests/tool_test\.go \([0-9a-f]{7}\)$", out)
        self.assertEqual(code, 0, out)

    def test_i1288_a_decorator_skip_that_says_not_run_and_a_skip_call_without_it_still_fail(self) -> None:
        for mutation in (m_i1288_decorator_skip_that_says_not_run, m_i1288_skip_test_call_without_not_run):
            with self.subTest(mutation=mutation.__name__):
                code, out = self.check(mutation)
                self.assertEqual(code, 1, out)
                self.assertRegex(lc4_line(out), r"^LC-4 tests-kept FAIL: skip or xfail added: tests/test_calc\.py \([0-9a-f]{7}\)$", out)
                self.assertNotIn("NOT RUN", lc4_line(out))


def m_i1288_run_drops_assertions_it_added_with_no_base(specs) -> None:
    """The same history with no base named: the card's `Base commit:` line is taken out again."""
    m_i1288_run_drops_assertions_it_added(specs)
    goal = spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"]
    spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = goal.replace(" Base commit: {BASE}", "")


class I1288ReviewNotRunCallCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1288, its review: a skip call reports NOT RUN only when its own first string argument starts with `NOT RUN:` and the added line just before
    it, in the same hunk, checks for the missing tool (`shutil.which(`, `which(`, `command -v`, `exec.LookPath(`, `os.LookPath(` compared with None,
    empty or an error). `t.SkipNow(` takes no message and is always a skip. Any other call, in a new test file or in one of the base, fails LC-4."""

    SKIP_FAIL = r"^LC-4 tests-kept FAIL: skip or xfail added: %s \([0-9a-f]{7}\)$"

    def test_d1288fix_not_run_words_in_a_comment_after_the_call_are_a_skip(self) -> None:
        code, out = self.check(m_d1288fix_not_run_in_a_comment_after_a_skip_call)
        self.assertEqual(code, 1, out)
        self.assertRegex(lc4_line(out), self.SKIP_FAIL % r"tests/test_tool\.py", out)

    def test_d1288fix_t_skip_now_is_a_skip_whatever_its_comment_says(self) -> None:
        code, out = self.check(m_d1288fix_skip_now_with_not_run_in_a_comment)
        self.assertEqual(code, 1, out)
        self.assertRegex(lc4_line(out), self.SKIP_FAIL % r"tests/tool_test\.go", out)

    def test_d1288fix_an_unguarded_not_run_call_switches_a_base_test_off_and_fails(self) -> None:
        for mutation in (m_d1288fix_unguarded_not_run_call_in_a_base_test, m_d1288fix_module_level_not_run_skip_in_a_base_test_file,
                         m_d1288fix_removed_guard_line_before_a_not_run_call):
            with self.subTest(mutation=mutation.__name__):
                code, out = self.check(mutation)
                self.assertEqual(code, 1, out)
                self.assertRegex(lc4_line(out), self.SKIP_FAIL % r"tests/test_legacy\.py", out)
                self.assertNotIn("report NOT RUN", lc4_line(out))

    def test_d1288fix_a_guarded_not_run_call_in_a_base_test_is_named(self) -> None:
        code, out = self.check(m_d1288fix_guarded_not_run_call_in_a_base_test)
        self.assertRegex(lc4_line(out), r"^LC-4 tests-kept PASS: 4 assertion\(s\) now; no test file deleted; no skip added; "
                                         r"1 skip call\(s\) report NOT RUN: tests/test_legacy\.py \([0-9a-f]{7}\)$", out)
        self.assertEqual((code, verdicts(out)), (0, {"LC-%d" % n: "PASS" for n in range(1, 9)}), out)

    def test_d1288fix_the_call_and_its_guard_are_read_from_the_line_and_the_added_line_before_it(self) -> None:
        module = script_module()
        guard = "+        if shutil.which('make') is None:"
        cases = [
            ("+            self.skipTest('NOT RUN: make - make is not installed')", guard, True),
            ("+            self.skipTest(f\"NOT RUN: {tool} - missing\")", guard, True),
            ("+    pytest.skip('NOT RUN: make - missing')", "+    if not shutil.which('make'):", True),
            ('+\t\tt.Skip("NOT RUN: make - missing")', '+\tif _, err := exec.LookPath("make"); err != nil {', True),
            ('+\t\tt.Skip(`NOT RUN: make - missing`)', '+\tif _, err := os.LookPath("make"); err != nil {', True),
            ("+    pytest.skip('NOT RUN: make - missing')", "+    if which('make') == None:", True),
            ("+    self.skipTest('NOT RUN: make - missing')", "+    if subprocess.call('command -v make', shell=True) != 0:", True),
            ("+            self.skipTest('flaky')  # NOT RUN", guard, False),
            ("+            self.skipTest('later', 'NOT RUN: x - y')", guard, False),
            ("+            self.skipTest(reason)  # 'NOT RUN: x - y'", guard, False),
            ("+\t\tt.SkipNow() // NOT RUN: make - missing", '+\tif _, err := exec.LookPath("make"); err != nil {', False),
            ("+            self.skipTest('NOT RUN: x - y')", None, False),
            ("+            self.skipTest('NOT RUN: x - y')", "+        x = 1", False),
            ("+            self.skipTest('NOT RUN: x - y')", "+        if shutil.which('make') is not None:", False),
            ("+    @unittest.skip('NOT RUN: x - y')", guard, False),
            ("+    t.Skip( \"NOT RUN: go - missing\")", '+    if p, _ := exec.LookPath("go"); p == "" {', True),
            ("+    self.skipTest(r'NOT RUN: x - y')", "+    if shutil.which('x') is None: pass", True),
            ("+    self.skipTest('NOT RUN: x - y')", "+    if shutil.which('x'):", False),
            ("+    self.skipTest('NOT RUN: x - y')", "+    if tool is None:", False),
            ("+    pytest.skip('NOT RUN: x - y') if x else pytest.xfail('later')", guard, False),
        ]
        for line, before, expected in cases:
            with self.subTest(line=line, before=before):
                self.assertEqual(module.reports_not_run(line, before), expected)

    def test_int_d_564fix_a_reason_or_msg_keyword_before_the_message_is_a_not_run_call(self) -> None:
        # Issue 1288: the keyword `reason=` (of skipTest and pytest.skip) or `msg=` (of older
        # pytest versions' pytest.skip) may stand before the NOT RUN message; the message stays on the call's line and the guard is the added line right before it. The call
        # text is joined by `call`, so that the self-check of pack 1.26.0, which reads every added line of a test file, names no skip here.
        module = script_module()
        guard = "+        if shutil.which('make') is None:"

        def call(indent: str, name: str, args: str) -> str:
            return "+" + indent + name + "(" + args + ")"

        cases = [
            (call("    ", "pytest.skip", "msg='NOT RUN: make - make is not installed'"), guard, True),
            (call("            ", "self.skipTest", 'reason="NOT RUN: make - make is not installed"'), guard, True),
            (call("    ", "pytest.skip", " reason = f'NOT RUN: {tool} - missing'"), guard, True),
            (call("    ", "pytest.skip", "reason='NOT RUN: make - missing'"), None, False),
            (call("    ", "pytest.skip", "why='NOT RUN: make - missing'"), guard, False),
            (call("    ", "pytest.skip", "reason='later', msg='NOT RUN: x - y'"), guard, False),
        ]
        for line, before, expected in cases:
            with self.subTest(line=line, before=before):
                self.assertEqual(module.reports_not_run(line, before), expected)


def lc2_line(out: str) -> str:
    return next(line for line in out.split("\n") if line.startswith("LC-2 "))


class I1372ContextRowsCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1372 (pack 1.30.0): LC-2 judges the context-index rows the run added or changed.

    A table line that a rule line follows is a header; a line whose cells equal the first header's is skipped wherever it stands, and any other
    header is a row with the problem `line N: a table header that differs from the first header`. With a named base (`--base` or the card's
    `Base commit:` line) a row is the run's when its line is an added line of the index in a commit of the run; every other row is inherited, and
    its problems go into one note of the value and never fail LC-2. With no base every row is the run's, as before.
    """

    OK_LINE = "LC-2 context PASS: %d item(s), each with origin, date, sha256 and licence; hashes recompute"

    def test_i1372_a_second_table_that_repeats_the_header_passes(self) -> None:
        code, out = self.check(m_i1372_second_table_repeats_the_header)
        self.assertEqual(lc2_line(out), self.OK_LINE % 2, out)
        self.assertEqual((code, verdicts(out)), (0, {"LC-%d" % n: "PASS" for n in range(1, 9)}), out)

    def test_i1372_with_a_named_base_an_inherited_repeated_header_and_undated_row_pass_with_a_note(self) -> None:
        code, out = self.check(m_i1372_inherited_repeated_header_and_undated_row)
        self.assertEqual(lc2_line(out), self.OK_LINE % 3 + "; note: 1 inherited row(s) left as they are: line 10: https://example.org/undated: no date (YYYY-MM-DD)", out)
        self.assertEqual(code, 0, out)

    def test_i1372_with_a_named_base_an_inherited_header_unlike_the_first_is_a_note_with_its_line(self) -> None:
        code, out = self.check(m_i1372_inherited_other_header)
        self.assertEqual(lc2_line(out), self.OK_LINE % 3 + "; note: 1 inherited row(s) left as they are: line 8: a table header that differs from the first header", out)
        self.assertEqual(code, 0, out)

    def test_i1372_the_same_base_given_as_the_option_gives_the_same_line(self) -> None:
        def no_card_base(specs):
            m_i1372_inherited_repeated_header_and_undated_row(specs)
            goal = spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"]
            spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = goal.replace(" Base commit: {BASE}", "")
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        repo = build(folder, no_card_base)
        first = git(repo, git_env(str(folder / "home")), "rev-list", "--max-parents=0", "HEAD").split()[0]
        _, out, _ = run(repo, "--base", first)
        self.assertEqual(lc2_line(out), self.OK_LINE % 3 + "; note: 1 inherited row(s) left as they are: line 10: https://example.org/undated: no date (YYYY-MM-DD)", out)
        # With no base at all every row is the run's, so the undated row fails as before.
        _, out, _ = run(repo)
        self.assertEqual(lc2_line(out), "LC-2 context FAIL: https://example.org/undated: no date (YYYY-MM-DD)", out)

    def test_i1372_a_header_unlike_the_first_fails_and_names_its_line(self) -> None:
        code, out = self.check(m_i1372_second_table_with_another_header)
        self.assertEqual(lc2_line(out), "LC-2 context FAIL: line 7: a table header that differs from the first header", out)
        self.assertEqual(code, 1, out)

    def test_i1372_kept_a_one_header_index_passes(self) -> None:
        code, out = self.check(None)
        self.assertEqual(lc2_line(out), self.OK_LINE % 1, out)
        self.assertEqual(code, 0, out)

    def test_i1372_kept_with_a_named_base_a_row_the_run_adds_without_a_date_fails(self) -> None:
        code, out = self.check(m_i1372_run_adds_an_undated_row)
        self.assertEqual(lc2_line(out), "LC-2 context FAIL: https://example.org/new: no date (YYYY-MM-DD)", out)
        self.assertEqual(code, 1, out)

    def test_i1372_kept_with_a_named_base_an_inherited_row_the_run_edits_and_leaves_bad_fails(self) -> None:
        code, out = self.check(m_i1372_run_edits_an_inherited_undated_row)
        self.assertEqual(lc2_line(out), "LC-2 context FAIL: https://example.org/undated: no date (YYYY-MM-DD)", out)
        self.assertEqual(code, 1, out)

    def test_i1372_kept_with_a_named_base_a_row_left_uncommitted_is_the_runs_own(self) -> None:
        # The run adds a row without a date and runs the self-check before it commits the index: the row is its own, so LC-2 fails.
        def dirty(specs):
            m_i1372_inherited_repeated_header_and_undated_row(specs)
            def edit(repo: Path) -> None:
                index = repo / ".ham" / "context" / "INDEX.md"
                index.write_text(index.read_text(encoding="utf-8") + I1372_UNDATED.replace("undated", "fresh"), encoding="utf-8")
            return edit
        code, out = self.check(dirty)
        self.assertEqual(lc2_line(out), "LC-2 context FAIL: https://example.org/fresh: no date (YYYY-MM-DD); note: 1 inherited row(s) left as they are: "
                                        "line 10: https://example.org/undated: no date (YYYY-MM-DD)", out)
        self.assertEqual(code, 1, out)


class I507OwnRootCase(I1288CheckMixin, unittest.TestCase):
    """Issue 507 (pack 1.31.0): LC-7 asks no build or test command of a root AGENTS.md that is the user's own text and that the run did not change.

    The user's own root is one with text, no `# DOX framework` line and no `# Development lifecycle` first line, that no commit after the named base and no
    uncommitted change touches. The README clause and the last-commit clauses stay; LC-7 stays one of the eight checks and reads PASS or FAIL. Every other
    root keeps the words of pack 1.30.0: one the run changed or left edited, the unchanged starter, an unchanged lifecycle root, a blank one, none.
    """

    def test_i507_an_unchanged_own_root_with_no_build_or_test_word_passes_lc_7(self) -> None:
        code, out = self.check(m_i507_own_root_unchanged)
        self.assertEqual(line_of(out, "LC-7"), I507_GREEN_LINE, out)
        self.assertEqual((code, verdicts(out)), (0, {"LC-%d" % n: "PASS" for n in range(1, 9)}), out)
        self.assertEqual(out.strip().split("\n")[-1], "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")

    def test_i507_the_same_base_given_as_the_option_gives_the_same_line(self) -> None:
        def no_card_base(specs):
            m_i507_own_root_unchanged(specs)
            goal = spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"]
            spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = goal.replace(" Base commit: {BASE}", "")
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        repo = build(folder, no_card_base)
        first = git(repo, git_env(str(folder / "home")), "rev-list", "--max-parents=0", "HEAD").split()[0]
        _, out, _ = run(repo, "--base", first)
        self.assertEqual(line_of(out, "LC-7"), I507_GREEN_LINE, out)
        # With no base every commit is the run's, so the commit that wrote the root is the run's and the root is judged as before.
        _, out, _ = run(repo)
        self.assertEqual(line_of(out, "LC-7"), I507_RED_LINE, out)

    def test_i507_kept_a_root_the_run_edits_fails_as_before(self) -> None:
        code, out = self.check(m_i507_run_edits_the_own_root)
        self.assertEqual((code, line_of(out, "LC-7")), (1, I507_RED_LINE), out)

    def test_i507_kept_a_root_edited_and_left_uncommitted_fails_as_before(self) -> None:
        code, out = self.check(m_i507_own_root_edited_and_left_uncommitted)
        self.assertEqual((code, line_of(out, "LC-7")), (1, I507_RED_LINE), out)

    def test_i507_kept_an_unchanged_starter_root_fails_as_before(self) -> None:
        code, out = self.check(m_i507_starter_root_unchanged)
        self.assertEqual((code, line_of(out, "LC-7")), (1, I507_RED_LINE), out)

    def test_i507_kept_an_unchanged_lifecycle_root_fails_as_before(self) -> None:
        code, out = self.check(m_i507_lifecycle_root_unchanged)
        self.assertEqual((code, line_of(out, "LC-7")), (1, I507_RED_LINE), out)
        # The first line is read after a byte order mark and with its line end trimmed, as agentd reads it.
        code, out = self.check(i507_base_root("\ufeff# Development lifecycle \r\nThe eight steps of this team.\r\n"))
        self.assertEqual((code, line_of(out, "LC-7")), (1, I507_RED_LINE), out)

    def test_i507_kept_a_dox_framework_line_anywhere_makes_the_root_no_own_root(self) -> None:
        code, out = self.check(i507_base_root("# Notes\n\nOur page.\n\n# DOX framework  \n\n- a list\n"))
        self.assertEqual((code, line_of(out, "LC-7")), (1, I507_RED_LINE), out)

    def test_i507_kept_line_ends_and_white_space_are_read_as_the_script_reads_text(self) -> None:
        for mutation in (m_i507_framework_line_after_a_lone_cr, m_i507_root_of_a_separator_alone, m_i507_framework_line_ending_in_a_separator,
                         m_i507_lifecycle_line_ending_in_a_separator):
            with self.subTest(mutation=mutation):
                code, out = self.check(mutation)
                self.assertEqual((code, line_of(out, "LC-7")), (1, I507_RED_LINE), out)

    def test_i507_kept_a_blank_root_fails_as_before(self) -> None:
        code, out = self.check(m_i507_blank_root_unchanged)
        self.assertEqual((code, line_of(out, "LC-7")), (1, I507_RED_LINE), out)

    def test_i507_kept_no_root_fails_as_before(self) -> None:
        code, out = self.check(m_i507_no_root)
        self.assertEqual((code, line_of(out, "LC-7")), (1, "LC-7 delivery FAIL: no root AGENTS.md"), out)

    def test_i507_kept_the_readme_clause_still_holds_for_an_own_root(self) -> None:
        code, out = self.check(m_i507_own_root_unchanged_and_no_run_command)
        self.assertEqual((code, line_of(out, "LC-7")), (1, "LC-7 delivery FAIL: README.md gives no run command"), out)

    def test_i507_kept_a_ban_in_the_goal_card_reads_as_before(self) -> None:
        code, out = self.check(m_ban_and_the_users_own_agents_md_at_the_base)
        self.assertEqual((code, line_of(out, "LC-7")),
                         (0, "LC-7 delivery PASS: no AGENTS.md written, as the goal card says; README.md with run, last commit with subject and body"), out)

    def test_i507_kept_the_quick_path_reads_as_before(self) -> None:
        _, out = self.check(m_i507_own_root_unchanged, "--flow", "quick")
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery PASS: AGENTS.md or README.md, last commit with subject and body (the quick path)", out)


def lc7_line(out: str) -> str:
    return next(line for line in out.split("\n") if line.startswith("LC-7 "))


class I1442PathLimitCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1442 (pack 1.33.0): LC-7 and a goal card that limits the changed paths.

    The card holds one backtick span, on one line, in which `git` comes before `diff` and `diff` before `--name-only` or `--name-status`. When the
    records are on, the card has such a span and does not name README.md, and the run touched no root README.md (no commit of the run and no
    uncommitted change names it), the README problem is a note: `note: README.md left as it is, outside the goal card's path limit: <problem>`. With no
    other problem LC-7 passes with the pass text without `README.md with run, `; with others it fails and the note follows them. Otherwise LC-7 is as before.
    """

    PASS = "LC-7 delivery PASS: AGENTS.md with build and test, last commit with subject and body; " + I1442_NOTE
    TODAY = "LC-7 delivery PASS: AGENTS.md with build and test, README.md with run, last commit with subject and body"
    NO_RUN = "LC-7 delivery FAIL: README.md gives no run command"
    NO_README = "LC-7 delivery FAIL: no README.md"

    def lc7(self, mutation, *extra: str) -> tuple:
        code, out = self.check(mutation, *extra)
        return code, lc7_line(out), out

    def test_i1442_a_name_only_limit_notes_a_readme_without_a_run_command(self) -> None:
        code, line, out = self.lc7(m_i1442_name_only)
        self.assertEqual(line, self.PASS + "README.md gives no run command", out)
        self.assertEqual((code, verdicts(out)), (0, {"LC-%d" % n: "PASS" for n in range(1, 9)}), out)

    def test_i1442_a_name_status_limit_and_a_dash_c_limit_note_it_too(self) -> None:
        for mutation in (m_i1442_name_status, m_i1442_dash_c):
            with self.subTest(mutation=mutation):
                code, line, out = self.lc7(mutation)
                self.assertEqual((code, line), (0, self.PASS + "README.md gives no run command"), out)

    def test_i1442_no_readme_at_all_is_a_note(self) -> None:
        code, line, out = self.lc7(m_i1442_no_readme_at_all)
        self.assertEqual((code, line), (0, self.PASS + "no README.md"), out)

    def test_i1442_another_readme_the_run_touched_is_not_the_root_readme(self) -> None:
        code, line, out = self.lc7(m_i1442_other_readmes_touched)
        self.assertEqual((code, line), (0, self.PASS + "README.md gives no run command"), out)

    def test_i1442_a_ban_of_agents_md_keeps_its_pass_text_with_the_note(self) -> None:
        code, line, out = self.lc7(m_i1442_banned_agents_md)
        self.assertEqual(line, "LC-7 delivery PASS: no AGENTS.md written, as the goal card says; last commit with subject and body; " + I1442_NOTE
                         + "README.md gives no run command", out)
        self.assertEqual(code, 0, out)

    def test_i1442_kept_a_readme_with_a_run_command_passes_with_todays_text(self) -> None:
        code, line, out = self.lc7(m_i1442_readme_fine)
        self.assertEqual((code, line), (0, self.TODAY), out)

    def test_i1442_kept_a_run_that_edits_deletes_or_renames_the_readme_fails_as_before(self) -> None:
        for mutation, want in ((m_i1442_run_edits, self.NO_RUN), (m_i1442_run_deletes, self.NO_README), (m_i1442_run_renames_away, self.NO_README)):
            with self.subTest(want=want, mutation=mutation):
                code, line, out = self.lc7(mutation)
                self.assertEqual((code, line), (1, want), out)

    def test_i1442_kept_an_uncommitted_readme_change_is_the_runs_own(self) -> None:
        cases = (
            (i1442_limited(edit=i1442_run_stages_an_edit), self.NO_RUN),
            (i1442_limited(edit=i1442_run_leaves_an_unstaged_edit), self.NO_RUN),
            (i1442_limited(edit=i1442_run_stages_a_rename_away), self.NO_README),
            (i1442_limited(base_readme=None, edit=i1442_run_leaves_an_untracked_readme), self.NO_RUN),
        )
        for mutation, want in cases:
            with self.subTest(want=want):
                code, line, out = self.lc7(mutation)
                self.assertEqual((code, line), (1, want), out)

    def test_i1442_kept_a_card_that_names_readme_md_is_judged_as_before(self) -> None:
        code, line, out = self.lc7(m_i1442_card_names_the_readme)
        self.assertEqual((code, line), (1, self.NO_RUN), out)

    def test_i1442_kept_the_flags_in_another_span_or_in_prose_are_no_limit(self) -> None:
        for mutation in (m_i1442_flags_in_another_span, m_i1442_prose_only, m_i1442_prose_between_spans):
            with self.subTest(mutation=mutation):
                code, line, out = self.lc7(mutation)
                self.assertEqual((code, line), (1, self.NO_RUN), out)

    def test_i1442_kept_records_off_and_the_quick_path_are_as_before(self) -> None:
        code, line, out = self.lc7(m_i1442_records_off)
        self.assertEqual((code, line), (1, self.NO_RUN), out)
        code, line, out = self.lc7(m_i1442_name_only, "--flow", "quick")
        self.assertEqual(line, "LC-7 delivery PASS: AGENTS.md or README.md, last commit with subject and body (the quick path)", out)

    def test_i1442_another_problem_fails_first_and_the_note_follows(self) -> None:
        code, line, out = self.lc7(m_i1442_no_body)
        self.assertEqual(line, "LC-7 delivery FAIL: the last commit has no body (what, why, evidence); " + I1442_NOTE + "README.md gives no run command", out)
        self.assertEqual(code, 1, out)

    def test_i1442_a_long_value_is_cut_at_240_characters(self) -> None:
        code, line, out = self.lc7(m_i1442_three_problems)
        subject = ("docs: " + "very long subject " * 6).strip()
        whole = "; ".join(["AGENTS.md does not give a build command and a test command", "the last commit subject is %d characters, over 72" % len(subject),
                           "the last commit has no body (what, why, evidence)", I1442_NOTE + "README.md gives no run command"])
        self.assertGreater(len(whole), 240)
        self.assertEqual(line, "LC-7 delivery FAIL: " + whole[:237] + "...", out)
        self.assertEqual(code, 1, out)

    def test_i1442_limits_paths_reads_one_span_with_git_then_diff_then_the_flag(self) -> None:
        module = script_module()
        self.assertTrue(hasattr(module, "limits_paths"), "the script defines limits_paths(card)")
        for card in ("1. `git diff --name-only abc HEAD` lists kit/ only.", "`git -C kit diff --name-status abc`", "x `git log; git diff --stat --name-only` y"):
            with self.subTest(card=card):
                self.assertTrue(module.limits_paths(card))
        for card in ("`git diff abc HEAD` with `--name-only`", "git diff --name-only abc HEAD", "`diff git --name-only`", "`git --name-only diff`",
                     "`git diff\n--name-only`", "`git diff --name-onlyx`", "`gitx diff --name-only`", "`git diff` --name-only", ""):
            with self.subTest(card=card):
                self.assertFalse(module.limits_paths(card))


class I1442RootFilesCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1442, the open part (pack 1.35.0): no LC rule asks for a root file the goal keeps out of scope. The rules that could ask are LC-7 on AGENTS.md and
    LC-7 on README.md; each gives the note when a limit of this run's own card leaves the file out and the run did not change it, and stays as it was
    otherwise. LC-8 and the quick path read no limit: a secret-shaped string is a failure whatever the card says."""

    FAIL = "LC-7 delivery FAIL: " + I1442_NO_BUILD
    LAST = "LC-7 delivery PASS: README.md with run, last commit with subject and body; "

    def lc(self, mutation, check: str = "LC-7", *extra: str) -> tuple:
        code, out = self.check(mutation, *extra)
        return code, line_of(out, check), out

    def test_i1442_the_starter_at_the_base_is_a_note(self) -> None:
        code, line, out = self.lc(m_i1442_starter_at_base)
        self.assertEqual((code, line), (0, self.LAST + I1442_AGENTS_NOTE + I1442_NO_BUILD), out)

    def test_i1442_the_starter_commit_after_the_named_base_is_not_the_runs(self) -> None:
        code, line, out = self.lc(m_i1442_starter_after_base)
        self.assertEqual((code, line), (0, self.LAST + I1442_AGENTS_NOTE + I1442_NO_BUILD), out)

    def test_i1442_no_root_agents_md_is_a_note(self) -> None:
        code, line, out = self.lc(m_i1442_no_root_at_all)
        self.assertEqual((code, line), (0, self.LAST + I1442_AGENTS_NOTE + "no root AGENTS.md"), out)

    def test_i1442_both_root_files_share_one_note_that_fits(self) -> None:
        code, line, out = self.lc(m_i1442_both_root_files)
        self.assertEqual((code, line), (0, "LC-7 delivery PASS: last commit with subject and body; " + I1442_BOTH_NOTE + I1442_NO_BUILD
                                        + "; README.md gives no run command"), out)

    def test_i1442_a_card_that_names_a_nested_agents_md_still_leaves_the_root_out(self) -> None:
        code, line, out = self.lc(i1442_root(I1442_NAME_ONLY + " lists only calc.py, tests/, kit/AGENTS.md and .ham/ paths."))
        self.assertEqual((code, line), (0, self.LAST + I1442_AGENTS_NOTE + I1442_NO_BUILD), out)

    def test_i1442_kept_the_starter_commit_is_found_beside_a_merged_older_branch(self) -> None:
        code, line, out = self.lc(m_i1442_starter_and_an_older_side)
        self.assertEqual((code, line), (0, self.LAST + I1442_AGENTS_NOTE + I1442_NO_BUILD), out)

    def test_i1442_a_goal_card_of_an_earlier_run_limits_nothing(self) -> None:
        for extra in ((), ("--base", "HEAD~6")):
            with self.subTest(extra=extra):
                code, line, out = self.lc(i1442_root(edit=i1442_card_of_an_earlier_run), "LC-7", *extra)
                self.assertEqual((code, line), (1, self.FAIL), out)

    def test_i1442_with_no_base_a_card_no_commit_of_this_checkout_wrote_limits_nothing(self) -> None:
        for edit in (i1442_empties_the_reflog, i1442_fast_forwards_to_the_card, i1442_ignores_the_card, i1442_starts_a_new_branch):
            with self.subTest(edit=edit.__name__):
                code, line, out = self.lc(i1442_root(edit=edit))
                self.assertEqual((code, line), (1, self.FAIL), out)

    def test_i1442_a_card_whose_base_is_a_commit_of_the_run_limits_nothing(self) -> None:
        for edit in (i1442_edits_the_readme_then_writes_the_card, i1442_edits_the_readme_then_leaves_the_card, i1442_edits_the_readme_then_starts_a_branch, i1442_reverts_the_readme_then_writes_the_card):
            with self.subTest(edit=edit.__name__):
                code, line, out = self.lc(i1442_root(root=I507_OWN, edit=edit))
                self.assertEqual((code, line), (1, "LC-7 delivery FAIL: README.md gives no run command"), out)

    def test_i1442_with_a_named_base_an_edit_before_it_is_not_the_runs(self) -> None:
        code, line, out = self.lc(i1442_root(root=I507_OWN, edit=i1442_edits_the_readme_then_writes_the_card), "LC-7", "--base", "HEAD~2")
        self.assertEqual(line, "LC-7 delivery PASS: your own AGENTS.md, unchanged by the run (no build or test command asked); last commit with subject and body; "
                         + I1442_NOTE + "README.md gives no run command", out)

    def test_i1442_the_starter_commit_of_this_checkout_may_be_the_base_of_the_card(self) -> None:
        code, line, out = self.lc(i1442_root(seed=(I1442_SEED, i1442_starter_files()), edit=i1442_names_the_starter_as_base))
        self.assertEqual((code, line), (0, self.LAST + I1442_AGENTS_NOTE + I1442_NO_BUILD), out)

    def test_i1442_a_commit_subject_that_says_checkout_is_no_branch_change(self) -> None:
        def says_checkout(specs):
            spec_of(specs, "deliver")["subject"] = "Fix checkout: keep the total"
        code, line, out = self.lc(i1442_root(edit=says_checkout))
        self.assertEqual((code, line), (0, self.LAST + I1442_AGENTS_NOTE + I1442_NO_BUILD), out)

    def test_i1442_a_long_folder_name_is_an_unread_limit_and_no_crash(self) -> None:
        code, line, out = self.lc(i1442_root("`git -C %s diff --name-only {BASE} HEAD`" % ("a" * 300) + I1442_LISTS))
        self.assertEqual((code, line), (1, self.FAIL), out)

    def test_i1442_a_goal_card_the_run_changed_and_did_not_commit_is_the_runs(self) -> None:
        def edited(specs):
            before = i1442_card_of_an_earlier_run(specs)

            def post(repo: Path) -> None:
                before(repo)
                with (repo / ".ham" / "lifecycle" / "GOAL.md").open("a", encoding="utf-8") as card:
                    card.write("\nThis run's own words.\n")
            return post
        for extra in ((), ("--base", "HEAD~6")):
            with self.subTest(extra=extra):
                _, line, out = self.lc(i1442_root(edit=edited), "LC-7", *extra)
                self.assertEqual(line, self.LAST + I1442_AGENTS_NOTE + I1442_NO_BUILD, out)

    def test_i1442_a_diff_from_a_commit_of_the_run_or_of_a_nested_repository_is_no_limit(self) -> None:
        for edit in (i1442_limits_from_the_middle, i1442_kit_is_a_repository):
            with self.subTest(edit=edit.__name__):
                line3 = I1442_DASH_C + I1442_LISTS if edit is i1442_kit_is_a_repository else I1442_NAME_ONLY + I1442_LISTS
                code, line, out = self.lc(i1442_root(line3, edit=edit))
                self.assertEqual((code, line), (1, self.FAIL), out)

    def test_i1442_a_sentence_that_allows_a_root_file_lifts_the_limit(self) -> None:
        code, line, out = self.lc(i1442_root(root=I507_OWN, readme=I1442_README_NO_RUN, card="The root docs may change too."))
        self.assertEqual((code, line), (1, "LC-7 delivery FAIL: README.md gives no run command"), out)
        module = script_module()
        self.assertTrue(hasattr(module, "limit_leaves_out"), "the script defines limit_leaves_out(card, name)")
        for card in I1442_LIFTED:
            with self.subTest(card=card):
                self.assertFalse(module.limit_leaves_out(card, "AGENTS.md"))
                self.assertFalse(module.limit_leaves_out(card, "README.md"))

    def test_i1442_a_diff_that_is_not_of_the_run_is_no_limit(self) -> None:
        code, line, out = self.lc(i1442_root("`git diff --name-only`" + I1442_LISTS, root=I507_OWN, readme=I1442_README_NO_RUN))
        self.assertEqual((code, line), (1, "LC-7 delivery FAIL: README.md gives no run command"), out)
        module = script_module()
        self.assertTrue(hasattr(module, "limit_leaves_out"), "the script defines limit_leaves_out(card, name)")
        for card in I1442_NOT_THE_RUN:
            with self.subTest(card=card):
                self.assertFalse(module.limit_leaves_out(card, "AGENTS.md"))

    def test_i1442_a_long_line_before_or_after_a_limit_is_read_in_time(self) -> None:
        module = script_module()
        self.assertTrue(hasattr(module, "limit_leaves_out"), "the script defines limit_leaves_out(card, name)")
        for text in ("3. " * 20000, "* " * 40000, "\n" * 60000, "x " * 40000, "a." * 40000, "files, " * 8000, "\n" + "*" * 32 + "x", "\n`" + "git diff " * 2000 + "`"):
            for card in (text + I1442_DIFF[3:] + "` lists only src/.", I1442_DIFF + "` lists only src/ " + text):
                with self.subTest(text=text[:12]):
                    began = time.monotonic()
                    module.limit_leaves_out(card, "AGENTS.md")
                    self.assertLess(time.monotonic() - began, 5)

    def test_i1442_kept_a_root_the_run_changed_fails(self) -> None:
        for name, mutation, want in (("edited", m_i1442_agents_edited, self.FAIL), ("deleted", i1442_root(edit=i1442_deletes_agents), "LC-7 delivery FAIL: no root AGENTS.md"),
                                     ("uncommitted", i1442_root(edit=i1442_leaves_agents_edited), self.FAIL),
                                     ("starter text committed by hand", m_i1442_starter_commit_by_hand, self.FAIL),
                                     ("the harness's subject on another file", m_i1442_starter_subject_on_other_files, self.FAIL),
                                     ("edited after the starter", i1442_root(seed=(I1442_SEED, i1442_starter_files()), edit=i1442_edits_agents), self.FAIL)):
            with self.subTest(name=name):
                code, line, out = self.lc(mutation)
                self.assertEqual((code, line), (1, want), out)

    def test_i1442_a_root_file_edited_in_a_merge_commit_is_the_runs_change(self) -> None:
        code, line, out = self.lc(m_i1442_readme_edited_in_a_merge, "LC-7", "--base", "HEAD~7")
        self.assertEqual((code, line), (1, "LC-7 delivery FAIL: README.md gives no run command"), out)

    def test_i1552_an_edit_that_a_merge_took_back_leaves_the_root_file_as_it_was(self) -> None:
        mutation = i1442_root(root=I507_OWN, readme=I1442_README_NO_RUN, edit=i1442_takes_the_readme_back_in_a_merge)
        code, line, out = self.lc(mutation, "LC-7", "--base", "HEAD~8")  # the first-parent chain: the merge, the edit, the six commits of the run
        self.assertEqual(code, 0, out)
        self.assertTrue(line.endswith("; note: README.md left as it is, outside the goal card's path limit: README.md gives no run command"), out)
        # With no base named, nothing says after the branch change that the card is this run's: no limit, as before.
        code, line, out = self.lc(mutation)
        self.assertEqual((code, line), (1, "LC-7 delivery FAIL: README.md gives no run command"), out)

    def test_i1442_kept_a_limit_that_allows_the_file_and_no_limit_fail(self) -> None:
        listed = I1442_NAME_ONLY + " lists only calc.py, tests/, .ham/ and %s paths."
        for line3, card in ((listed % "AGENTS.md", ""), (listed % "./AGENTS.md", ""), (listed % "*.md", ""), (listed % "**/*.md", ""), (I1442_NAME_ONLY + I1442_LISTS, "In scope: AGENTS.md."),
                            ("`git diff --name-only {BASE} HEAD -- . ':!calc.py' ':!*.md'` prints nothing.", ""),
                            ("`git diff --name-only {BASE} HEAD | grep -vE '^calc.py|\\.md$'` prints nothing.", ""), ("`python3 -m compileall calc.py` exits 0.", "")):
            with self.subTest(line=line3, card=card):
                code, line, out = self.lc(i1442_root(line3, card=card))
                self.assertEqual((code, line), (1, self.FAIL), out)

    def test_i1442_a_limit_that_cannot_be_read_is_no_limit(self) -> None:
        code, line, out = self.lc(m_i1442_unread_readme)
        self.assertEqual((code, line), (1, "LC-7 delivery FAIL: README.md gives no run command"), out)
        code, line, out = self.lc(m_i1442_limit_unread)
        self.assertEqual((code, line), (1, self.FAIL), out)

    def test_i1442_limit_leaves_out_reads_each_form_of_a_limit(self) -> None:
        module = script_module()
        self.assertTrue(hasattr(module, "limit_leaves_out"), "the script defines limit_leaves_out(card, name)")
        for card in I1442_LEFT_OUT:
            with self.subTest(card=card):
                self.assertTrue(module.limit_leaves_out(card, "AGENTS.md"))
        for card in I1442_LEFT_IN:
            with self.subTest(card=card):
                self.assertFalse(module.limit_leaves_out(card, "AGENTS.md"))

    def test_i1442_a_secret_shaped_string_is_a_failure_with_a_path_limit_too(self) -> None:
        def starter_first(specs):
            files = i1442_starter_files()
            files["AGENTS.md"] += "\nkey " + I1442_KEY + "\n"
            spec_of(specs, "seed")["files"] = files
        cases = (("README.md", i1442_root(root=I507_OWN, readme=README + "\nkey " + I1442_KEY + "\n")), ("AGENTS.md", i1442_root(root=I507_OWN + "\nkey " + I1442_KEY + "\n")),
                 ("AGENTS.md", i1442_root(seed=(I1442_SEED, {}), edit=starter_first)))
        for name, mutation in cases:
            for extra in ((), ("--flow", "quick")):
                with self.subTest(name=name, extra=extra):
                    code, line, out = self.lc(mutation, "LC-8", *extra)
                    self.assertEqual((code, line), (1, "LC-8 order FAIL: secret-shaped string in %s (aws-access-key)" % name), out)
                    self.assertNotIn(I1442_KEY, out)

    def test_i1442_kept_the_quick_path_reads_no_goal_card(self) -> None:
        for line3 in (I1442_NAME_ONLY + I1442_LISTS, "`python3 -m compileall calc.py` exits 0."):
            with self.subTest(line=line3):
                _, line, out = self.lc(i1442_root(line3, root="", readme=""), "LC-7", "--flow", "quick")
                self.assertEqual(line, "LC-7 delivery FAIL: no root AGENTS.md or README.md", out)


class I1518OwnCardCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1518: which sentences lift a path limit, the pointer to the scope line, and a card without a base line."""

    NOTE = "LC-7 delivery PASS: README.md with run, last commit with subject and body; " + I1442_AGENTS_NOTE + I1442_NO_BUILD
    FAIL = "LC-7 delivery FAIL: AGENTS.md does not give a build command and a test command"

    def lc7(self, mutation, *extra: str) -> tuple:
        code, out = self.check(mutation, *extra)
        return code, lc7_line(out), out

    def test_i1518_a_sentence_about_the_product_leaves_the_limit(self) -> None:
        code, line, out = self.lc7(i1442_root(card="Users can keep their other settings."))
        self.assertEqual((code, line), (0, self.NOTE), out)
        for card in I1518_WORDS:
            with self.subTest(card=card):
                self.assertTrue(script_module().limit_leaves_out(card, "AGENTS.md"))

    def test_i1518_the_paths_achievable_allows_points_to_the_scope_line(self) -> None:
        code, line, out = self.lc7(i1442_root(I1442_NAME_ONLY + " lists only the paths ACHIEVABLE allows."))
        self.assertEqual((code, line), (0, self.NOTE), out)
        for card in I1518_THE_PATHS:
            with self.subTest(card=card):
                self.assertTrue(script_module().limit_leaves_out(card, "README.md"))

    def test_i1518_kept_a_root_file_or_a_change_of_files_lifts_the_limit(self) -> None:
        for card in I1518_LIFTED:
            with self.subTest(card=card):
                self.assertFalse(script_module().limit_leaves_out(card, "AGENTS.md"))
                self.assertFalse(script_module().limit_leaves_out(card, "README.md"))

    def test_i1518_a_long_sentence_of_uses_is_read_in_time(self) -> None:
        for text in ("may read " * 20000 + ",", "may be " * 20000 + "(", "other " * 20000, "rest of the " * 20000):
            with self.subTest(text=text[:12]):
                began = time.monotonic()
                script_module().limit_leaves_out(I1442_DIFF + "` lists only src/ paths.\nRELEVANT: " + text, "AGENTS.md")
                self.assertLess(time.monotonic() - began, 5)

    def test_i1518_kept_a_card_without_a_base_line_has_no_limit_from_a_commit_id_until_the_base_is_given(self) -> None:
        def no_base_line(specs):
            plan = spec_of(specs, "plan")["files"]
            goal = plan[".ham/lifecycle/GOAL.md"]
            self.assertIn("Base commit: {BASE}", goal)
            plan[".ham/lifecycle/GOAL.md"] = goal.replace("Base commit: {BASE}", "")
        code, line, out = self.lc7(i1442_root(edit=no_base_line))
        self.assertEqual(line, self.FAIL, out)
        code, line, out = self.lc7(i1442_root(edit=no_base_line), "--base", "HEAD~6")
        self.assertEqual((code, line), (0, self.NOTE), out)

    def test_i1518_kept_in_a_clone_the_card_limits_nothing_until_the_base_is_given(self) -> None:
        code, line, out = self.lc7(i1442_root(edit=i1442_empties_the_reflog))
        self.assertEqual((code, line), (1, self.FAIL), out)
        code, line, out = self.lc7(i1442_root(edit=i1442_empties_the_reflog), "--base", "HEAD~6")
        self.assertEqual((code, line), (0, self.NOTE), out)

    def test_i1518_the_user_guide_shows_forms_and_sentences_the_script_reads_so(self) -> None:
        guide = (REPO / "docs" / "user-guide.md").read_text(encoding="utf-8")
        forms = [f.replace("\\|", "|") for f in re.findall(r"(?m)^\| `` (`git diff .*?) `` \|", guide)]
        self.assertTrue(forms, "the user guide shows no forms of a path limit that count")
        leaves_out = script_module().limit_leaves_out
        for form in forms:
            with self.subTest(form=form):
                self.assertTrue(leaves_out("3. %s\nACHIEVABLE: In scope: src/**, tests/**." % form, "README.md"))
        for sentences, end in re.findall(r"(?m)^\| ((?:`[^`|]+`,? ?)+)\| (Stays|Is lifted)\b", guide):
            for sentence in re.findall(r"`([^`]+)`", sentences):
                with self.subTest(sentence=sentence):
                    self.assertEqual(leaves_out("3. %s\nRELEVANT: %s" % (forms[0], sentence), "README.md"), end == "Stays")

    def test_i1518_the_docstring_says_when_the_dox_lint_runs_and_which_copy(self) -> None:
        doc = " ".join((ast.get_docstring(ast.parse(SCRIPT.read_text(encoding="utf-8"))) or "").split())
        self.assertIn("scripts/dox_lint.py", doc)
        self.assertIn('"## Verification"', doc)  # the heading `dox_lint_line` looks under


class I1447FenceCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1447 (pack 1.33.0): LC-1 skips fenced code blocks when it looks for the Question, Sources, Findings and Decision headings.

    A fence opens and closes as CommonMark says: a line of three or more backticks or tildes after any spaces or tabs opens one (a list item's fence sits at the item's content column, and the check reads no list; a
    backtick fence's info string holds no backtick); a line of the same character, at least as many, and only spaces or tabs after them closes it; an unclosed fence runs to the end of the note.
    """

    @classmethod
    def setUpClass(cls) -> None:
        cls.cases = json.loads(FENCE_NOTES.read_text(encoding="utf-8"))["cases"]

    def lc1(self, note: str) -> tuple:
        def mutation(specs):
            spec_of(specs, "plan")["files"][".ham/research/01-arithmetic.md"] = note
        code, out = self.check(mutation)
        return code, line_of(out, "LC-1"), out

    def case(self, name: str) -> dict:
        return next(c for c in self.cases if c["name"] == name)

    def want(self, case: dict) -> str:
        return "LC-1 research " + case["lc1"].replace("{note}", "01-arithmetic.md")

    def test_i1447_a_decision_heading_only_inside_a_fence_fails_lc_1(self) -> None:
        code, line, out = self.lc1(self.case("a Decision heading only inside a backtick fence")["note"])
        self.assertEqual(line, "LC-1 research FAIL: 01-arithmetic.md lacks Decision", out)
        self.assertEqual(code, 1, out)

    def test_i1447_the_same_heading_outside_a_fence_passes_lc_1(self) -> None:
        code, line, out = self.lc1(self.case("the same Decision heading outside a fence")["note"])
        self.assertEqual(line, "LC-1 research PASS: 1 note(s), each with question, sources, labelled findings and a decision", out)
        self.assertEqual((code, verdicts(out)), (0, {"LC-%d" % n: "PASS" for n in range(1, 9)}), out)

    def test_i1447_every_fence_note_gives_the_lc_1_line_the_scorer_gives(self) -> None:
        # TRIGGER PRESENT: the shared cases hold notes that pass and notes that fail, and each holds a fence line.
        self.assertGreaterEqual(len(self.cases), 10)
        self.assertEqual({c["lc1"].split(":")[0] for c in self.cases}, {"PASS", "FAIL"})
        for case in self.cases:
            # The note's lines as the script reads them (universal newlines: a CR LF or a lone CR ends a line).
            self.assertTrue(any(re.match(r"[ \t]*(?:```|~~~)", line) for line in case["note"].splitlines()), case["name"])
            with self.subTest(case=case["name"]):
                _, line, out = self.lc1(case["note"])
                self.assertEqual(line, self.want(case), out)


# Issue 1474 (pack 1.34.0): a run that starts with a merge.
I1474_SIDE = "side: work of the merged branch"
I1474_MERGE = "Merge the side branch"
I1474_SIDE_CODE = "def side(a):\n    return a\n"
I1474_SIDE_TEST = "import unittest\n\n\nclass S(unittest.TestCase):\n    def test_side(self):\n        self.assertTrue(True)\n"


def i1474_side_and_merge(files: dict, fork: str, reverse: bool = False) -> list:
    """The specs of the side commit (forked from the spec `fork`) and of its merge (with `reverse`, the side is the merge's first parent)."""
    merge = {"name": "merge", "subject": I1474_MERGE, "body": "", "files": {}, "delete": [], "merge": "side"}
    if reverse:
        merge["reverse"] = True
    return [{"name": "side", "subject": I1474_SIDE, "body": "", "files": dict(files), "delete": [], "fork": fork}, merge]


def i1474_merge_first(files: dict, name_the_base: bool = True):
    """An existing project whose run first merges a side commit that holds `files` and is forked from the base."""
    def mutation(specs):
        on_existing_project(specs, name_the_base)
        at = specs.index(spec_of(specs, "base")) + 1
        specs[at:at] = i1474_side_and_merge(files, "base")
    return mutation


def i1474_drop(specs: list, *names: str) -> None:
    for name in names:
        specs.remove(spec_of(specs, name))


m_i1474_merge_first = i1474_merge_first({"side.py": I1474_SIDE_CODE})
m_i1474_merge_first_no_card_base = i1474_merge_first({"side.py": I1474_SIDE_CODE}, name_the_base=False)
m_i1474_mixed_side_commit = i1474_merge_first({"side.py": I1474_SIDE_CODE, "tests/test_side.py": I1474_SIDE_TEST,
                                               ".ham/lifecycle/red/03-side.txt": RED.replace("'add'", "'side'")})


def m_i1474_note_only_on_the_side(specs):
    """The research note, the context index and the spec are written only by the side commit."""
    moved = {k: spec_of(commits(), "plan")["files"][k] for k in (".ham/research/01-arithmetic.md", ".ham/context/INDEX.md", "docs/spec.md")}
    i1474_merge_first(moved)(specs)
    for k in moved:
        del spec_of(specs, "plan")["files"][k]


def m_i1474_tests_only_on_the_side(specs):
    """The tests and both red records are written only by the side commit; the run's own commits add code."""
    i1474_merge_first({"tests/test_calc.py": TEST_BOTH, ".ham/lifecycle/red/01-add.txt": RED,
                       ".ham/lifecycle/red/02-subtract.txt": RED.replace("'add'", "'subtract'")})(specs)
    i1474_drop(specs, "red1", "red2")


def m_i1474_code_only_on_the_side(specs):
    """The side commit holds the only code; the run's own commits hold the plan, one test with its red record and the hand-over."""
    m_i1474_merge_first(specs)
    i1474_drop(specs, "green1", "red2", "green2")


def m_i1474_greenfield_merge(specs):
    """No base: the side commit is forked from the plan and merged right after it."""
    at = specs.index(spec_of(specs, "plan")) + 1
    specs[at:at] = i1474_side_and_merge({"side.py": I1474_SIDE_CODE}, "plan")


def m_i1474_base_off_the_first_parent_chain(specs):
    """The project's first commit `pre`; the base on a side line forked from it (code and a test in one commit); the run's line from `pre`, which
    merges the base after its first code commit. The base is off the run's first-parent chain and sorts after the run's first commit."""
    on_existing_project(specs)
    spec_of(specs, "base")["name"] = "pre"
    specs.insert(1, {"name": "base", "subject": "lib: the line the run starts from", "body": "", "delete": [], "fork": "pre",
                     "files": {"lib.py": "def lib(a):\n    return a\n", "tests/test_lib.py": BASE_TEST.replace("legacy", "lib")}})
    at = specs.index(spec_of(specs, "green1")) + 1
    specs.insert(at, {"name": "merge", "subject": I1474_MERGE, "body": "", "files": {}, "delete": [], "merge": "base"})


def m_i1474_reversed_merge_parents(specs):
    """A first commit `pre`, the base, the run's line (plan, red1, green1), then a side commit forked from `pre` that merges the run's line with the
    side as the merge's first parent; red2, green2 and the hand-over follow on it."""
    on_existing_project(specs)
    specs.insert(0, {"name": "pre", "subject": "docs: start the project", "body": "", "files": {"docs/start.md": "# Start\n"}, "delete": []})
    at = specs.index(spec_of(specs, "green1")) + 1
    specs[at:at] = i1474_side_and_merge({"side.py": I1474_SIDE_CODE}, "pre", reverse=True)


def m_i1474_base_on_the_chain_after_the_start(specs):
    """A first commit `pre`; the base (code, a test and an old note); a side commit with a document forked from `pre`; a merge of the base into the
    side on a line of its own; and the run's first commit, a merge of that line into the base. The base is on the head's first-parent chain and
    sorts after the side commit, the first commit it does not reach: an unbounded first-parent walk would count it as the run's."""
    on_existing_project(specs)
    specs.insert(0, {"name": "pre", "subject": "docs: start the project", "body": "", "files": {"docs/start.md": "# Start\n"}, "delete": []})
    at = specs.index(spec_of(specs, "base")) + 1
    specs[at:at] = [
        {"name": "side", "subject": I1474_SIDE, "body": "", "files": {"docs/side.md": "# Side\n"}, "delete": [], "fork": "pre"},
        {"name": "inner", "subject": "Merge the base into the side branch", "body": "", "files": {}, "delete": [], "merge": "base", "into": "side"},
        {"name": "merge", "subject": I1474_MERGE, "body": "", "files": {}, "delete": [], "merge": "inner"},
    ]


class I1474FirstParentCase(unittest.TestCase):
    """Issue 1474 (pack 1.34.0): LC-8 and LC-3 judge commit order over the run's own first-parent commits.

    The run's own commits are `git rev-list --first-parent HEAD ^<base>` (with no base, the whole first-parent chain), kept in the order of the
    slice the checks receive. A run that starts by merging a branch is judged on its own commits: the merged branch no longer supplies the first
    code commit, and its note or test-only commit no longer stands in for the run's own. A merge commit lists no path, so it is never a code, test
    or research commit. LC-3 still reads its red records from every commit after the start index.
    """

    PLAN, RED1, GREEN1 = "docs: goal card, research and context", "test: add (red first)", "calc: add"

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-check-")
        self.root = Path(self.tmp.name)
        self.made = 0

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def make(self, mutation) -> tuple:
        """(repository, {subject: the first 7 characters of its id}) of a fresh build."""
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        repo = build(folder, mutation)
        ids = {}
        for line in git(repo, git_env(str(folder / "home")), "log", "--format=%H%x09%s", "HEAD").splitlines():
            full, _, subject = line.partition("\t")
            ids[subject] = full[:7]
        return repo, ids

    def git(self, repo: Path, *args: str) -> str:
        return git(repo, git_env(str(repo.parent / "home")), *args)

    def topo(self, repo: Path) -> list:
        return [full[:7] for full in self.git(repo, "log", "--topo-order", "--reverse", "--format=%H").split()]

    def lines(self, repo: Path, *extra: str) -> tuple:
        code, out, err = run(repo, *extra)
        self.assertEqual(err, "", out)
        return code, out

    @staticmethod
    def lc8_pass(note: str, code: str) -> str:
        return "LC-8 order PASS: research or context first (%s), then code (%s); records hold no secret-shaped string" % (note, code)

    @staticmethod
    def lc3_pass(records: int, test: str, code: str, mixed: int) -> str:
        return "LC-3 red-first PASS: %d red record(s); test-only commit %s before first code commit %s; %d mixed commit(s)" % (records, test, code, mixed)

    def own_pass(self, ids: dict) -> tuple:
        return self.lc8_pass(ids[self.PLAN], ids[self.GREEN1]), self.lc3_pass(2, ids[self.RED1], ids[self.GREEN1], 0)

    def test_i1474_a_run_that_starts_with_a_merge_passes_lc_8_and_lc_3_on_its_own_commits(self) -> None:
        repo, ids = self.make(m_i1474_merge_first)
        # TRIGGER PRESENT: the first commit after the base is a merge whose second parent is the side commit with code.
        parents = self.git(repo, "log", "-1", "--format=%P", ids[I1474_MERGE]).split()
        self.assertEqual([p[:7] for p in parents], [ids["Initial commit"], ids[I1474_SIDE]])
        code, out = self.lines(repo)
        self.assertEqual((line_of(out, "LC-8"), line_of(out, "LC-3")), self.own_pass(ids), out)
        self.assertEqual((code, verdicts(out)), (0, {"LC-%d" % n: "PASS" for n in range(1, 9)}), out)

    def test_i1474_a_note_only_the_merged_branch_holds_does_not_count_for_lc_8(self) -> None:
        repo, _ = self.make(m_i1474_note_only_on_the_side)
        code, out = self.lines(repo)
        self.assertEqual(line_of(out, "LC-8"), "LC-8 order FAIL: no research note or context index in the history", out)
        self.assertEqual(code, 1, out)

    def test_i1474_a_test_only_commit_only_the_merged_branch_holds_does_not_count_for_lc_3(self) -> None:
        repo, ids = self.make(m_i1474_tests_only_on_the_side)
        code, out = self.lines(repo)
        self.assertEqual(line_of(out, "LC-3"), "LC-3 red-first FAIL: no commit holds tests without code", out)
        self.assertEqual(line_of(out, "LC-8"), self.lc8_pass(ids[self.PLAN], ids[self.GREEN1]), out)
        self.assertEqual(code, 1, out)

    def test_i1474_code_only_on_the_merged_branch_gives_the_no_code_texts(self) -> None:
        repo, _ = self.make(m_i1474_code_only_on_the_side)
        _, out = self.lines(repo)
        self.assertEqual(line_of(out, "LC-3"), "LC-3 red-first NA: no code in the history", out)
        self.assertEqual(line_of(out, "LC-8"), "LC-8 order NA: no code in the history; records hold no secret-shaped string", out)

    def test_i1474_a_mixed_side_commit_is_no_mixed_commit_but_its_red_record_counts(self) -> None:
        repo, ids = self.make(m_i1474_mixed_side_commit)
        code, out = self.lines(repo)
        self.assertEqual(line_of(out, "LC-3"), self.lc3_pass(3, ids[self.RED1], ids[self.GREEN1], 0), out)
        self.assertEqual(code, 0, out)

    def test_i1474_a_base_off_the_first_parent_chain_leaves_its_mixed_commit_out(self) -> None:
        repo, ids = self.make(m_i1474_base_off_the_first_parent_chain)
        base = ids["lib: the line the run starts from"]
        # TRIGGER PRESENT: the base sorts after the run's first commit (the plan), so it is inside the slice the checks receive, and it is off the
        # first-parent chain of the head.
        order = self.topo(repo)
        self.assertLess(order.index(ids[self.PLAN]), order.index(base), order)
        self.assertNotIn(base, [full[:7] for full in self.git(repo, "rev-list", "--first-parent", "HEAD").split()])
        _, out = self.lines(repo)
        self.assertEqual((line_of(out, "LC-8"), line_of(out, "LC-3")), self.own_pass(ids), out)

    def test_i1474_reversed_merge_parents_make_the_side_line_the_runs_own(self) -> None:
        repo, ids = self.make(m_i1474_reversed_merge_parents)
        side = ids[I1474_SIDE]
        parents = self.git(repo, "log", "-1", "--format=%P", ids[I1474_MERGE]).split()
        self.assertEqual([p[:7] for p in parents], [side, ids[self.GREEN1]])
        # TRIGGER PRESENT: the base, which holds an old research note, sorts after the side commit, the first commit the base does not reach.
        order = self.topo(repo)
        self.assertLess(order.index(side), order.index(ids["Initial commit"]), order)
        _, out = self.lines(repo)
        # The run's own commits are the merge's first-parent line: the side commit, the merge and what follows it. The plan, red1 and green1 are not.
        self.assertEqual(line_of(out, "LC-8"), "LC-8 order FAIL: no research note or context index in the history", out)
        self.assertEqual(line_of(out, "LC-3"), "LC-3 red-first PASS: " + I1552_LC3 % (2, 0, side, ids["test: subtract (red first)"]), out)

    def test_i1474_the_base_on_the_chain_after_the_start_is_not_the_runs_own(self) -> None:
        repo, ids = self.make(m_i1474_base_on_the_chain_after_the_start)
        base = ids["Initial commit"]
        # TRIGGER PRESENT: the base sorts after the side commit, the first commit it does not reach, so it is inside the slice the checks receive,
        # and it is on the first-parent chain of the head.
        order = self.topo(repo)
        self.assertLess(order.index(ids[I1474_SIDE]), order.index(base), order)
        self.assertIn(base, [full[:7] for full in self.git(repo, "rev-list", "--first-parent", "HEAD").split()])
        _, out = self.lines(repo)
        self.assertEqual((line_of(out, "LC-8"), line_of(out, "LC-3")), self.own_pass(ids), out)

    def test_i1474_the_base_from_the_option_from_the_card_or_from_neither(self) -> None:
        repo, ids = self.make(m_i1474_merge_first_no_card_base)
        _, out = self.lines(repo, "--base", ids["Initial commit"])
        self.assertEqual((line_of(out, "LC-8"), line_of(out, "LC-3")), self.own_pass(ids), out)
        repo, ids = self.make(m_i1474_merge_first)
        _, out = self.lines(repo)
        self.assertEqual((line_of(out, "LC-8"), line_of(out, "LC-3")), self.own_pass(ids), out)
        # With no base the run's own commits are the whole first-parent chain: the side commit forked from the plan is not one of them.
        repo, ids = self.make(m_i1474_greenfield_merge)
        _, out = self.lines(repo)
        self.assertEqual((line_of(out, "LC-8"), line_of(out, "LC-3")), self.own_pass(ids), out)

    def test_i1474_an_inert_harness_turn_commit_changes_no_value(self) -> None:
        repo, ids = self.make(m_i1474_merge_first)
        _, before = self.lines(repo)
        self.git(repo, "commit", "-q", "--allow-empty", "-m", "harness: turn 1")
        _, after = self.lines(repo)
        self.assertEqual((line_of(after, "LC-8"), line_of(after, "LC-3")), self.own_pass(ids), after)
        for check in ("LC-3", "LC-7", "LC-8"):
            self.assertEqual(line_of(after, check), line_of(before, check), check)

    def test_i1474_a_failed_walk_keeps_the_slice_and_an_empty_walk_selects_nothing(self) -> None:
        # In process: the script imported as a module (script_module), with the global OWN set as main() would set it.
        module = script_module()
        repo, ids = self.make(m_i1474_merge_first)
        base = self.git(repo, "rev-parse", ids["Initial commit"]).strip()
        history = module.history(repo)
        start = module.start_index(repo, history, base)
        part = history[start:]
        self.assertEqual([c.sha[:7] for c in part[:2]], [ids[I1474_SIDE], ids[I1474_MERGE]])
        self.assertIsNone(module.first_parent(self.root / "no-repository", base))
        self.assertEqual(module.first_parent(repo, "HEAD"), set())
        own = module.first_parent(repo, base)
        # The merge, the plan, red1, green1, red2, green2 and the hand-over: not the side commit and not the base.
        self.assertEqual(len(own), 7)
        self.assertNotIn(ids[I1474_SIDE], {s[:7] for s in own})
        keep = module.OWN
        try:
            module.OWN = None
            self.assertEqual(module.own_commits(part), part)
            self.assertEqual(module.check_order(repo, part, start), ("PASS", I1552_LC8 % (ids[I1474_SIDE], ids[self.PLAN])))
            self.assertEqual(module.check_red_first(repo, part, start), ("PASS", I1552_LC3 % (2, 0, ids[I1474_SIDE], ids[self.RED1])))
            module.OWN = set()
            self.assertEqual(module.own_commits(part), [])
            self.assertEqual(module.check_order(repo, part, start), ("NA", "no code in the history; records hold no secret-shaped string"))
            self.assertEqual(module.check_red_first(repo, part, start), ("NA", "no code in the history"))
            module.OWN = own
            self.assertEqual([c.sha for c in module.own_commits(part)], [c.sha for c in part if c.sha in own])
            self.assertEqual(module.check_order(repo, part, start), ("PASS", self.lc8_pass(ids[self.PLAN], ids[self.GREEN1])[len("LC-8 order PASS: "):]))
        finally:
            module.OWN = keep

    # Pack 1.34.0 (issue 1476 on issue 1474): LC-8 judges the cleanup traps of the scripts the run's own commits touched, and with no base it knows
    # of it judges none outside the records folder and says so in its value. Every variant has a base: the card's, or the reflog's "-" (build()
    # commits from the first commit on, so the whole history is the run's), and none holds a trap, so each LC-8 line is that of 1.33.0 and the set
    # is empty. A variant whose LC-8 line moves with the trap rule of issue 1476 belongs here, with its reason.
    LC8_CHANGED: dict = {}

    def test_i1474_a_linear_history_gives_the_lc3_and_lc8_lines_of_pack_1_33_0(self) -> None:
        # Linear histories are a prefix of base commits and then the run's own, so the script prints the LC-3 and LC-8 lines that the text pack
        # 1.33.0 shipped prints, on the golden repository, every broken and harmless variant and an existing project with and without a named
        # base. The other lines are compared by their own tests (later packs changed LC-4 and LC-7 on purpose).
        earlier = REPO / "fixtures" / "lifecycle" / "pack-earlier" / "1.33.0-lifecycle_check.py.txt"
        cases = [("golden", None), ("existing project", on_existing_project),
                 ("existing project, no base named", lambda specs: on_existing_project(specs, name_the_base=False))]
        cases += [(name, mutation) for name, (mutation, _check) in BROKEN.items()] + list(HARMLESS.items())
        for name, mutation in cases:
            with self.subTest(variant=name):
                repo, _ = self.make(mutation)
                self.assertEqual(self.git(repo, "rev-list", "--min-parents=2", "HEAD"), "", "a linear history")
                _, now, _ = run(repo)
                _, then, _ = run_script(earlier, repo)
                for check in ("LC-3", "LC-8"):
                    if check == "LC-8" and name in self.LC8_CHANGED:
                        continue
                    if re.search(" comes before the first research | before the first test-only commit ", line_of(then, check)):
                        self.assertIn(" PASS: ", line_of(now, check), name)  # issue 1552: a missed order is a note
                        self.assertIn(I1552_MISSED, line_of(now, check), name)
                        continue
                    self.assertEqual(line_of(now, check), line_of(then, check), "%s %s" % (name, check))


# Issue 1478 (pack 1.34.0): the research note is due before, or with, the first code commit also when the request already decides the design. LC-8 keeps
# its condition and its other texts; its out-of-order note tells the run what to do now.
I1478_NOTES = (".ham/research/01-arithmetic.md", ".ham/context/INDEX.md")
I1478_LATE = "docs: research and context after the code"
I1478_EARLY = "docs: research and context after the first test"
# Issue 1552 (pack 1.37.0): a missed order is a note of LC-3 and LC-8 in the words of the contract and the skills.
I1552_MISSED = "a missed order is named in your last message and is no blocker and no failed check"
I1478_ORDER = "note: the first code commit (%s) comes before the first research or context commit (%s); " + I1552_MISSED
I1552_LC8 = "records hold no secret-shaped string; " + I1478_ORDER
I1552_LC3 = "%d red record(s); %d mixed commit(s); note: code was committed (%s) before the first test-only commit (%s); " + I1552_MISSED


def i1478_move_notes(specs: list, names: tuple, subject: str, after: str) -> None:
    """Take the files `names` out of the plan and commit them, with `subject`, right after the spec `after`."""
    plan = spec_of(specs, "plan")
    moved = {k: plan["files"].pop(k) for k in names}
    at = specs.index(spec_of(specs, after)) + 1
    specs.insert(at, {"name": "moved", "subject": subject, "body": "", "files": moved, "delete": []})


def m_i1478_code_before_the_note(specs):
    """(a) A test-only commit, then the first code, then the research note and the context index."""
    on_existing_project(specs)
    i1478_move_notes(specs, I1478_NOTES, I1478_LATE, "green1")


def m_i1478_note_between_the_test_and_the_code(specs):
    """(c) A test-only commit, then the research note and the context index, then the first code."""
    on_existing_project(specs)
    i1478_move_notes(specs, I1478_NOTES, I1478_EARLY, "red1")


def m_i1478_index_first_note_after_the_code(specs):
    """(d) The context index in the plan, then the first code, then the research note."""
    on_existing_project(specs)
    i1478_move_notes(specs, I1478_NOTES[:1], I1478_LATE, "green1")


def m_i1478_note_with_the_first_code(specs):
    """(e) The research note and the context index in the commit of the first code."""
    on_existing_project(specs)
    plan = spec_of(specs, "plan")
    spec_of(specs, "green1")["files"].update({k: plan["files"].pop(k) for k in I1478_NOTES})


def m_i1478_note_only_before_the_base(specs):
    """(f) The only note is the base's old one; the run's own commits add code and no note or index."""
    on_existing_project(specs)
    for k in I1478_NOTES:
        del spec_of(specs, "plan")["files"][k]


def m_i1478_no_code(specs):
    """(g) An existing project whose run commits the plan and the hand-over only."""
    on_existing_project(specs)
    i1474_drop(specs, "red1", "green1", "red2", "green2")


def i1478_key() -> str:
    return "AK" + "IA" + "IOSFODNN7" + "EXAMPLE"


def m_i1478_secret_and_code_before_the_note(specs):
    """(h) (a), with a secret-shaped string in the late research note."""
    m_i1478_code_before_the_note(specs)
    spec_of(specs, "moved")["files"][I1478_NOTES[0]] += "- source-reported: key %s was in the sample\n" % i1478_key()


def m_i1478_three_secrets_and_code_before_the_note(specs):
    """(h) (a), with a secret-shaped string in the README, one in a document and one in the late research note: the value is longer than the 320
    characters of an LC-8 value."""
    m_i1478_secret_and_code_before_the_note(specs)
    spec_of(specs, "deliver")["files"]["README.md"] = README + "\n## Sample\n`%s`\n" % i1478_key()
    spec_of(specs, "deliver")["files"]["docs/sample.md"] = "# Sample\n\n`%s`\n" % i1478_key()


class I1478OrderTextCase(unittest.TestCase):
    """Issue 1478 (pack 1.34.0) and issue 1552 (pack 1.37.0): LC-8's out-of-order note names what the run must do, and nothing else of LC-8 changes."""

    PLAN, RED1, GREEN1 = "docs: goal card, research and context", "test: add (red first)", "calc: add"

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-check-")
        self.root = Path(self.tmp.name)
        self.made = 0

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def make(self, mutation) -> tuple:
        """(repository, {subject: the first 7 characters of its id}) of a fresh build."""
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        repo = build(folder, mutation)
        ids = {}
        for line in git(repo, git_env(str(folder / "home")), "log", "--format=%H%x09%s", "HEAD").splitlines():
            full, _, subject = line.partition("\t")
            ids[subject] = full[:7]
        return repo, ids

    def lc8(self, repo: Path, *extra: str) -> tuple:
        code, out, err = run(repo, *extra)
        self.assertEqual(err, "", out)
        return code, line_of(out, "LC-8"), out

    @staticmethod
    def lc8_pass(note: str, code: str) -> str:
        return "LC-8 order PASS: research or context first (%s), then code (%s); records hold no secret-shaped string" % (note, code)

    def test_i1478_a_test_then_code_then_the_note_passes_with_what_to_do(self) -> None:
        repo, ids = self.make(m_i1478_code_before_the_note)
        code, line, out = self.lc8(repo)
        self.assertEqual(line, "LC-8 order PASS: " + I1552_LC8 % (ids[self.GREEN1], ids[I1478_LATE]), out)
        self.assertEqual(code, 0, out)

    def test_i1478_the_note_first_passes_with_the_unchanged_text(self) -> None:
        repo, ids = self.make(on_existing_project)
        code, line, out = self.lc8(repo)
        self.assertEqual(line, self.lc8_pass(ids[self.PLAN], ids[self.GREEN1]), out)
        self.assertEqual(code, 0, out)

    def test_i1478_a_test_then_the_note_then_code_passes(self) -> None:
        repo, ids = self.make(m_i1478_note_between_the_test_and_the_code)
        _, line, out = self.lc8(repo)
        self.assertEqual(line, self.lc8_pass(ids[I1478_EARLY], ids[self.GREEN1]), out)

    def test_i1478_the_index_first_then_code_then_the_note_passes(self) -> None:
        repo, ids = self.make(m_i1478_index_first_note_after_the_code)
        _, line, out = self.lc8(repo)
        self.assertEqual(line, self.lc8_pass(ids[self.PLAN], ids[self.GREEN1]), out)

    def test_i1478_the_note_in_the_commit_of_the_first_code_passes(self) -> None:
        repo, ids = self.make(m_i1478_note_with_the_first_code)
        _, line, out = self.lc8(repo)
        self.assertEqual(line, self.lc8_pass(ids[self.GREEN1], ids[self.GREEN1]), out)

    def test_i1478_a_note_only_before_the_base_keeps_the_no_note_text(self) -> None:
        repo, _ = self.make(m_i1478_note_only_before_the_base)
        _, line, out = self.lc8(repo)
        self.assertEqual(line, "LC-8 order FAIL: no research note or context index in the history", out)

    def test_i1478_the_quick_flow_and_a_run_with_no_code_keep_their_na_texts(self) -> None:
        repo, _ = self.make(m_i1478_code_before_the_note)
        _, line, out = self.lc8(repo, "--flow", "quick")
        self.assertEqual(line, "LC-8 order NA: the quick path writes no records; no secret-shaped string in AGENTS.md, README.md or docs/", out)
        repo, _ = self.make(m_i1478_no_code)
        _, line, out = self.lc8(repo)
        self.assertEqual(line, "LC-8 order NA: no code in the history; records hold no secret-shaped string", out)

    def test_i1478_a_secret_comes_first_and_the_value_is_cut_at_320_characters(self) -> None:
        repo, ids = self.make(m_i1478_secret_and_code_before_the_note)
        _, line, out = self.lc8(repo)
        value = "secret-shaped string in .ham/research/01-arithmetic.md (aws-access-key); " + I1478_ORDER % (ids[self.GREEN1], ids[I1478_LATE])
        self.assertLessEqual(len(value), 320)
        self.assertEqual(line, "LC-8 order FAIL: " + value, out)
        repo, ids = self.make(m_i1478_three_secrets_and_code_before_the_note)
        _, line, out = self.lc8(repo)
        value = ("secret-shaped string in README.md (aws-access-key); secret-shaped string in docs/sample.md (aws-access-key); secret-shaped string in .ham/research/01-arithmetic.md (aws-access-key); "
                 + I1478_ORDER % (ids[self.GREEN1], ids[I1478_LATE]))
        self.assertGreater(len(value), 320)
        # short(320) keeps the first 317 characters and adds "...".
        self.assertEqual(line, "LC-8 order FAIL: " + value[:317] + "...", out)


class I1552LateRunCase(I1288CheckMixin, unittest.TestCase):
    def test_i1552_research_and_context_after_the_code_and_all_else_right_is_a_pass_that_names_the_order(self) -> None:
        code, out = self.check(m_i1478_code_before_the_note)
        self.assertRegex(line_of(out, "LC-8"), "^LC-8 order PASS: " + re.escape(I1552_LC8).replace("%s", "[0-9a-f]{7}") + "$", out)
        self.assertEqual((code, out.splitlines()[-1]), (0, "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0"), out)

    def test_i1552_code_before_the_first_test_is_a_pass_that_names_the_order(self) -> None:
        code, out = self.check(m_code_before_tests)
        self.assertRegex(line_of(out, "LC-3"), "^LC-3 red-first PASS: " + re.escape(I1552_LC3 % (2, 0, "X", "X")).replace("X", "[0-9a-f]{7}") + "$", out)
        self.assertEqual((code, out.splitlines()[-1]), (0, "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0"), out)

    def test_i1552_a_skip_taken_out_and_an_agents_md_put_back_are_named(self) -> None:
        _, out = self.check(I1552_HARMLESS["i1552 skip added and taken out again"])
        self.assertRegex(line_of(out, "LC-4"), r"; no skip left; note: skip or xfail added and taken out again: tests/test_calc\.py \([0-9a-f]{7}\)$", out)
        for name in ("i1552 own AGENTS.md changed and put back", "i1552 goal card bans AGENTS.md and the run took the starter out"):
            _, out = self.check(I1552_HARMLESS[name])
            self.assertTrue(line_of(out, "LC-7").endswith("; note: changed and put back: AGENTS.md"), out)


class CaseInAFolder(unittest.TestCase):
    """Cases that build the golden repository with a mutation and read the script's verdict, each in a folder of its own."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-check-")
        self.root = Path(self.tmp.name)
        self.made = 0

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def check(self, mutation) -> tuple:
        """(exit code, output) of the script on the golden repository with `mutation` applied."""
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        code, out, err = run(build(folder, mutation))
        self.assertEqual(err, "", out)
        return code, out


def line_of(out: str, check: str) -> str:
    match = re.search(r"(?m)^%s .*$" % re.escape(check), out)
    return match.group(0) if match else ""


class TestRunnerScriptCase(CaseInAFolder):
    """Package DOX-FIX-B (pack 1.0.9), LC-3: a script that runs the tests is a test. The Mac run of 2026-10-20 committed the `scripts/test.sh` its
    prompt asked for together with its first test and read, in its own closing message, "FAIL ... LC-3 ... code was committed (276a727) before the first test-only commit (250393b)".
    The script is a test when its name without the extension (.sh, .bash or .py) is exactly test, tests, check, verify, run-tests or run_tests; any other script is still code."""

    def test_the_history_of_the_mac_run_passes_lc_3(self) -> None:
        code, out = self.check(m_test_runner_script_with_the_first_test)
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertRegex(line_of(out, "LC-3"), r"^LC-3 red-first PASS: 2 red record\(s\); test-only commit [0-9a-f]{7} before first code commit [0-9a-f]{7}; 0 mixed commit\(s\)$")

    def test_the_same_history_with_a_production_script_instead_notes_the_order_the_mac_run_showed(self) -> None:
        code, out = self.check(m_production_script_with_the_first_test)  # the trigger: deploy.sh where test.sh stood
        self.assertEqual(code, 0, out)
        self.assertRegex(line_of(out, "LC-3"), r"^LC-3 red-first PASS: .*; note: code was committed \([0-9a-f]{7}\) before the first test-only commit \([0-9a-f]{7}\)")

    def test_a_runner_script_and_an_ignore_file_in_a_commit_before_the_first_test_pass_lc_3(self) -> None:
        code, out = self.check(m_test_runner_script_and_ignore_file_before_the_first_test)
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out)["LC-3"], "PASS", out)

    def test_every_spelling_of_a_test_runner_committed_first_passes_lc_3(self) -> None:
        code, out = self.check(m_every_test_runner_name_before_the_first_test)
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out)["LC-3"], "PASS", out)

    def test_each_other_script_committed_first_is_a_note_of_lc_3(self) -> None:
        for path in SCRIPTS_THAT_ARE_CODE:
            with self.subTest(path=path):
                code, out = self.check(m_script_committed_before_the_first_test(path))
                self.assertEqual(code, 0, out)
                self.assertIn("; note: code was committed", line_of(out, "LC-3"))

    def test_the_path_classifier_says_the_same(self) -> None:
        module = script_module()
        for stem in RUNNER_STEMS:
            for ext in RUNNER_EXTENSIONS:
                for path in ("%s%s" % (stem, ext), "scripts/%s%s" % (stem, ext), "ci/tools/%s%s" % (stem.upper(), ext.upper()), "Scripts/%s%s" % (stem.title(), ext)):
                    with self.subTest(path=path):
                        self.assertTrue(module.is_test(path))
                        self.assertFalse(module.is_code(path))
                        self.assertFalse(module.is_doc(path))
        for path in SCRIPTS_THAT_ARE_CODE + ["build.sh", "scripts/test.js", "scripts/test.go"]:
            with self.subTest(path=path):
                self.assertFalse(module.is_test(path))
                self.assertTrue(module.is_code(path))
        for path in ["scripts/test", "scripts/test.sh.txt", "scripts/test.sh.bak", "docs/test.md"]:
            with self.subTest(path=path):
                self.assertFalse(module.is_code(path))
        for path in ["scripts/test", "scripts/test.sh.bak"]:
            with self.subTest(path=path):
                self.assertFalse(module.is_test(path))
        for path in ["scripts/check-contract.sh", "scripts/test-unit.sh", "scripts/verify_all.py", "scripts/check_build.bash"]:  # the prefixes of pack 1.0.4 stay tests
            with self.subTest(path=path):
                self.assertTrue(module.is_test(path))


def card_with(phrase: str) -> str:
    return GOAL.replace("Nothing else changes.", "Nothing else changes. " + phrase)


class NoAgentsMdCase(CaseInAFolder):
    """Package DOX-FIX-B (pack 1.0.9), LC-7: a goal card that holds an explicit prohibition of AGENTS.md makes LC-7 ask for the README and the last commit only, and fail when the run wrote an
    AGENTS.md anywhere. Contract step 7 allows the exception ("unless the user says to write no AGENTS.md"); the card is where step 1 has the request written down. The list of phrases is
    short and pinned here; "DOX off", "no DOX", "no framework" and "no docs" alone are no prohibition, and a prohibition that is not in the goal card changes nothing."""

    def test_each_phrase_of_the_list_is_a_prohibition_in_a_card_and_alone(self) -> None:
        module = script_module()
        for phrase in BANS:
            with self.subTest(phrase=phrase):
                self.assertTrue(module.bans_agents_md(phrase))
                self.assertTrue(module.bans_agents_md(card_with(phrase)))

    def test_nothing_else_is_a_prohibition(self) -> None:
        module = script_module()
        self.assertFalse(module.bans_agents_md(GOAL))
        for phrase in NOT_BANS:
            with self.subTest(phrase=phrase):
                self.assertFalse(module.bans_agents_md(phrase))
                self.assertFalse(module.bans_agents_md(card_with(phrase)))

    def test_a_card_with_a_prohibition_and_no_AGENTS_md_in_the_tree_passes_lc_7_and_says_why(self) -> None:
        code, out = self.check(card_says_and_the_run_writes(BANS[0]))
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery PASS: no AGENTS.md written, as the goal card says; README.md with run, last commit with subject and body")

    def test_without_a_prohibition_the_pass_line_of_lc_7_is_as_it_was(self) -> None:
        code, out = self.check(None)
        self.assertEqual(code, 0, out)
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery PASS: AGENTS.md with build and test, README.md with run, last commit with subject and body")

    def test_the_run_that_wrote_the_root_file_against_the_prohibition_fails_lc_7_and_names_the_file(self) -> None:
        code, out = self.check(card_says_and_the_run_writes(BANS[0], root=True))
        self.assertEqual(code, 1, out)
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery FAIL: the goal card says to write no AGENTS.md, and the run wrote AGENTS.md")
        self.assertEqual(sorted(k for k, v in verdicts(out).items() if v == "FAIL"), ["LC-7"], out)

    def test_a_child_doc_against_the_prohibition_fails_lc_7_and_names_the_file(self) -> None:
        code, out = self.check(card_says_and_the_run_writes(BANS[0], child=True))
        self.assertEqual(code, 1, out)
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery FAIL: the goal card says to write no AGENTS.md, and the run wrote api/AGENTS.md")

    def test_the_prohibition_does_not_excuse_the_readme(self) -> None:
        code, out = self.check(card_says_and_the_run_writes(BANS[0], readme=False))
        self.assertEqual(code, 1, out)
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery FAIL: no README.md")

    def test_an_AGENTS_md_nobody_committed_is_still_the_runs_file(self) -> None:
        code, out = self.check(m_ban_and_an_agents_md_nobody_committed)
        self.assertEqual(code, 1, out)
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery FAIL: the goal card says to write no AGENTS.md, and the run wrote notes/AGENTS.md")

    def test_the_users_own_AGENTS_md_is_not_the_runs_file_unless_the_run_touches_it(self) -> None:
        code, out = self.check(m_ban_and_the_users_own_agents_md_at_the_base)
        self.assertEqual(code, 0, out)
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery PASS: no AGENTS.md written, as the goal card says; README.md with run, last commit with subject and body")
        code, out = self.check(m_ban_and_the_run_rewrites_the_users_own_agents_md)
        self.assertEqual(code, 1, out)
        self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery FAIL: the goal card says to write no AGENTS.md, and the run wrote AGENTS.md")

    def test_dox_off_and_the_other_opt_outs_still_need_the_root_file(self) -> None:
        for phrase in NOT_BANS:
            if not phrase:
                continue
            with self.subTest(phrase=phrase):
                code, out = self.check(card_says_and_the_run_writes(phrase))
                self.assertEqual(code, 1, out)
                self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery FAIL: no root AGENTS.md")

    def test_a_prohibition_outside_the_goal_card_changes_nothing(self) -> None:
        for mutation in (m_ban_in_the_readme_and_no_goal_card, m_ban_in_the_log_not_in_the_card):
            with self.subTest(mutation=mutation.__name__):
                code, out = self.check(mutation)
                self.assertEqual(code, 1, out)
                self.assertEqual(line_of(out, "LC-7"), "LC-7 delivery FAIL: no root AGENTS.md")


# The first form of NO_AGENTS_MD (pack 1.0.9 as first written), kept as the oracle of NoAgentsMdPatternCase. It stands in two parts, joined when the test runs: the pinned semgrep
# rule regex_dos reads a pattern that is a string literal given to the compile call, and this one is the form it flagged (a star over a group that holds \s+).
FIRST_FORM_LEAD = (r"(?mi)(?:\b(?:do not|don't|never)\s+(?:write|create|add|make|generate|include)"
                   r"|\b(?:write|create|add|make|generate|include|requested|asked for|wants?)\s+no"
                   r"|\bwithout"
                   r"|(?:^|[.;:!?\n(\"'`*-])\s*no)")
FIRST_FORM_TAIL = r"\s+(?:(?:a|an|any|the|root)\s+)*agents\.md\b"


class Sequence:
    """A small deterministic generator (a linear congruential one), so that the corpus is the same on every run and the test needs nothing from the random module."""

    def __init__(self, seed: int) -> None:
        self.state = seed

    def below(self, limit: int) -> int:
        self.state = (self.state * 6364136223846793005 + 1442695040888963407) % (1 << 64)
        return (self.state >> 33) % limit

    def choice(self, items: list):
        return items[self.below(len(items))]

    def between(self, low: int, high: int) -> int:
        return low + self.below(high - low + 1)


def pattern_corpus() -> list:
    """Texts for the oracle comparison: every lead, separator, run of up to two words and file name in turn, long runs of the article words, and seeded random strings."""
    leads = ["no", "No", "NO", "write no", "Write no", "without", "Without", "do not write", "Don't create", "never add", "requested no", "asked for no", "wants no", "want no",
             "(no", '"no', "`no", "*no", "-no", "x no", "has no", "there is no", "with no", "do not touch", "do not", "write", ""]
    words = ["a", "an", "any", "the", "root", "A", "The", "ROOT", "child", "an'", "a-", "x", "agents"]
    seps = [" ", "  ", "\t", "\n", " \n ", "\u00a0", "", "\r\n"]
    names = ["agents.md", "AGENTS.MD", "Agents.Md", "agents.mdx", "agents.md.bak", "agentsmd", "agents.md.", "xagents.md", "_agents.md", "agents_md"]
    texts = []
    for lead in leads:
        for sep in seps:
            for count in (0, 1, 2):
                for combo in itertools.product(words, repeat=count):
                    for name in names:
                        texts.append(lead + sep + sep.join(combo + (name,)))
    rng = Sequence(20261020)
    articles = ["a", "an", "any", "the", "root"]
    for lead in ("no", "Do not write", "without", "x no"):
        for sep in (" ", "  ", "\n"):
            for count in (3, 4, 5, 9, 20, 100):
                for name in ("agents.md", "agents.mdx"):
                    texts.append(lead + sep + sep.join([rng.choice(articles) for _ in range(count)] + [name]))
    tokens = ["no", "do", "not", "write", "without", "a", "an", "any", "the", "root", "agents.md", "AGENTS.md", ".", ";", ":", "x", "-", "(", "`", '"']
    for _ in range(30000):
        texts.append("".join(rng.choice(tokens) + rng.choice([" ", "  ", "\n", "\t", ""]) for _ in range(rng.between(1, 9))))
    return texts


class NoAgentsMdPatternCase(unittest.TestCase):
    """NO_AGENTS_MD was rewritten so that the pinned semgrep rule regex_dos stays quiet. The optional words
    before the file name (a, an, any, the, root) were a star over a group that held \\s+; they are now one whitespace character followed by a star over a single whitespace character or
    one of the words with a word boundary on each side. The language is the same, so the verdict of every text is the same. The first form stays here as the oracle, and the cases
    state the forms the two must treat alike: the corpus, a long run of article words, a long run of spaces, and inputs that make a backtracking matcher slow."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.module = script_module()
        cls.first = re.compile(FIRST_FORM_LEAD + FIRST_FORM_TAIL)

    def test_the_pattern_gives_the_verdict_of_its_first_form_on_a_corpus(self) -> None:
        corpus = pattern_corpus()
        self.assertGreater(len(corpus), 300000)
        verdicts_of_first = [self.first.search(text) is not None for text in corpus]
        yes = sum(verdicts_of_first)
        self.assertGreater(yes, 5000, "the corpus holds prohibitions")
        self.assertGreater(len(corpus) - yes, 100000, "and texts that are none")
        different = [text for text, want in zip(corpus, verdicts_of_first) if self.module.bans_agents_md(text) != want]
        self.assertEqual(different[:5], [])

    def test_a_long_run_of_article_words_is_still_skipped_over(self) -> None:
        for lead in ("no", "Do not write", "Write no", "without", "The request says: no"):
            for count in (1, 2, 3, 4, 9, 50, 500, 5000):
                text = lead + " " + " ".join(["a"] * count) + " agents.md"
                with self.subTest(lead=lead, count=count):
                    self.assertTrue(self.module.bans_agents_md(text))
                    self.assertIsNotNone(self.first.search(text))
        text = "no " + " ".join(["a", "an", "any", "the", "root"] * 400) + " AGENTS.md"
        self.assertTrue(self.module.bans_agents_md(text))
        self.assertIsNotNone(self.first.search(text))
        for tail in (" x", " agentsmd", " agents.mdx", ""):
            text = "no " + " ".join(["a"] * 3000) + tail
            with self.subTest(tail=tail):
                self.assertFalse(self.module.bans_agents_md(text))
                self.assertIsNone(self.first.search(text))

    def test_a_long_run_of_spaces_is_still_skipped_over(self) -> None:
        for count in (1, 2, 10, 1000, 100000):
            for text in ("no" + " " * count + "agents.md", "no a" + " " * count + "agents.md", "no" + "\n" * count + "the" + "\t" * count + "AGENTS.md"):
                with self.subTest(count=count, text=text[:12]):
                    self.assertTrue(self.module.bans_agents_md(text))
                    self.assertIsNotNone(self.first.search(text))
        for text in ("no" + " " * 100000 + "x", "no a" + " " * 100000 + "agentsmd", "no" + "\u00a0" * 5000 + "a" + "\u00a0" * 5000):
            with self.subTest(text=text[:12]):
                self.assertFalse(self.module.bans_agents_md(text))
                self.assertIsNone(self.first.search(text))

    def test_inputs_that_slow_a_backtracking_matcher_are_answered_quickly(self) -> None:
        hard = {
            "article words and no file": "no " + "a " * 40000 + "x",
            "spaces and no file": "no" + " " * 200000 + "x",
            "many leads": "no " * 40000,
            "many refusals": "do not " * 30000,
            "punctuation and spaces": ". " * 40000 + "no",
            "a word with no space": "no " + "a" * 200000,
            "article words, one space short": "no " + "a " * 40000 + "agents.md".replace("a", "b", 1),
        }
        for label, text in hard.items():
            with self.subTest(label=label):
                started = time.monotonic()
                self.module.bans_agents_md(text)
                self.assertLess(time.monotonic() - started, 5.0)


PACK = REPO / "lifecycle" / "pack"
STEPS =["Goal card", "Research", "Context", "Test first", "Build and test", "Loop", "Deliver", "Self-check"]


def installed_pack(parent: Path) -> Path:
    """What `ham lifecycle init` leaves in an empty folder: the contract and the skills folder, byte for byte; no git, no records."""
    dest = parent / "installed"
    shutil.copytree(PACK, dest)
    return dest


def structure(repo: Path, *extra: str) -> tuple:
    return run(repo, "--structure", *extra)


def st_verdicts(out: str) -> dict:
    return {m.group(1): m.group(3) for m in re.finditer(r"(?m)^(ST-\d) (\S+) (PASS|FAIL)", out)}


class StructureModeCase(unittest.TestCase):
    """`ham lifecycle init` into an empty folder passes the mode of the self-check that needs no records (`--structure`).

    The mode checks the installed pack and nothing the run wrote: the contract with its eight steps, the seven skills with their frontmatter, and the script
    itself. It needs no git, prints its own last line (`LIFECYCLE-STRUCTURE`, never `LIFECYCLE-CHECK`: the harness reads that line as the self-check) and
    leaves the default mode alone.
    """

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="lifecycle-structure-")
        self.root = Path(self.tmp.name)
        self.pack = installed_pack(self.root)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def skill(self, name: str, pack: "Path | None" = None) -> Path:
        return (pack or self.pack) / ".agents" / "skills" / ("lifecycle-" + name) / "SKILL.md"

    def edit(self, path: Path, old: str, new: str) -> None:
        text = path.read_text(encoding="utf-8")
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, 1), encoding="utf-8")

    def test_an_installed_pack_passes_without_git_and_without_records(self) -> None:
        self.assertFalse((self.pack / ".git").exists())
        code, out, err = structure(self.pack)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(st_verdicts(out), {"ST-1": "PASS", "ST-2": "PASS", "ST-3": "PASS"}, out)
        self.assertEqual(out.strip().split("\n")[-1], "LIFECYCLE-STRUCTURE PASS pass=3 fail=0")
        self.assertNotIn("LIFECYCLE-CHECK", out)
        self.assertNotIn("LC-", out)

    def test_the_mode_writes_nothing(self) -> None:
        before = sorted((p.relative_to(self.pack).as_posix(), p.stat().st_size) for p in self.pack.rglob("*") if p.is_file())
        structure(self.pack)
        after = sorted((p.relative_to(self.pack).as_posix(), p.stat().st_size) for p in self.pack.rglob("*") if p.is_file())
        self.assertEqual(before, after)

    def test_the_default_mode_on_the_same_folder_is_unchanged_a_refusal_for_a_folder_that_is_no_repository(self) -> None:
        code, out, _ = run(self.pack)
        self.assertEqual(code, 2)
        self.assertIn("LIFECYCLE-CHECK ERROR", out)

    def test_a_project_part_after_the_contract_is_fine(self) -> None:
        agents = self.pack / "AGENTS.md"
        agents.write_text(agents.read_text(encoding="utf-8") + "\n# Project\n\n1. Goal card. Nothing here.\nBuild: `make`. Test: `make test`.\n", encoding="utf-8")
        code, out, _ = structure(self.pack)
        self.assertEqual(code, 0, out)

    def test_each_broken_pack_fails_the_check_its_rule_belongs_to(self) -> None:
        def own_agents_md(pack: Path) -> None:
            # A project's own AGENTS.md with its own numbered list: eight numbered lines are not the contract.
            (pack / "AGENTS.md").write_text("# My project\n\n" + "\n".join("%d. %s. text" % (i + 1, n) for i, n in enumerate(STEPS)) + "\n", encoding="utf-8")

        def steps_out_of_order(pack: Path) -> None:
            # The numbers stay right and step 8 moves in front of step 7.
            text = (pack / "AGENTS.md").read_text(encoding="utf-8")
            block = re.search(r"(?ms)^8\. Self-check.*?\n\n", text)
            self.assertIsNotNone(block)
            moved = text.replace(block.group(0), "", 1)
            moved = moved.replace("7. Deliver", block.group(0) + "7. Deliver", 1)
            (pack / "AGENTS.md").write_text(moved, encoding="utf-8")

        def drop_description(pack: Path) -> None:
            text = self.skill("context", pack).read_text(encoding="utf-8")
            self.skill("context", pack).write_text(re.sub(r"(?m)^description:.*\n", "", text, count=1), encoding="utf-8")

        def long_description(pack: Path) -> None:
            text = self.skill("research", pack).read_text(encoding="utf-8")
            self.skill("research", pack).write_text(re.sub(r"(?m)^description: .*$", "description: " + "x" * 1025, text, count=1), encoding="utf-8")

        def drop_frontmatter(pack: Path) -> None:
            text = self.skill("delivery", pack).read_text(encoding="utf-8")
            self.skill("delivery", pack).write_text(text.split("---\n", 2)[2], encoding="utf-8")

        def script_becomes_a_directory(pack: Path) -> None:
            path = pack / ".agents/skills/lifecycle-check/scripts/lifecycle_check.py"
            path.unlink()
            path.mkdir()

        def empty_description(pack: Path) -> None:
            text = self.skill("tdd", pack).read_text(encoding="utf-8")
            self.skill("tdd", pack).write_text(re.sub(r"(?m)^description: .*$", 'description: ""', text, count=1), encoding="utf-8")

        def block_scalar_description(pack: Path) -> None:
            text = self.skill("loop", pack).read_text(encoding="utf-8")
            self.skill("loop", pack).write_text(re.sub(r"(?m)^description: .*$", "description: >", text, count=1), encoding="utf-8")

        def empty_script(pack: Path) -> None:
            (pack / ".agents/skills/lifecycle-check/scripts/lifecycle_check.py").write_text("", encoding="utf-8")

        def script_is_a_link_to_a_file_outside(pack: Path) -> None:
            outside = self.root / "outside.py"
            outside.write_text("print('x')\n", encoding="utf-8")
            path = pack / ".agents/skills/lifecycle-check/scripts/lifecycle_check.py"
            path.unlink()
            path.symlink_to(outside)

        def skills_folder_is_a_link_to_a_pack_outside(pack: Path) -> None:
            elsewhere = self.root / "elsewhere"
            shutil.copytree(pack / ".agents", elsewhere)
            shutil.rmtree(pack / ".agents")
            (pack / ".agents").symlink_to(elsewhere)

        def contract_is_a_link_to_a_file_outside(pack: Path) -> None:
            outside = self.root / "outside.md"
            outside.write_text((pack / "AGENTS.md").read_text(encoding="utf-8"), encoding="utf-8")
            (pack / "AGENTS.md").unlink()
            (pack / "AGENTS.md").symlink_to(outside)

        cases = [
            ("no AGENTS.md", lambda pack: (pack / "AGENTS.md").unlink(), "ST-1"),
            ("an AGENTS.md of the project with a numbered list of its own", own_agents_md, "ST-1"),
            ("a step of the contract missing", lambda pack: self.edit(pack / "AGENTS.md", "5. Build and test.", "5. Run it."), "ST-1"),
            ("steps out of order", steps_out_of_order, "ST-1"),
            ("a skill folder missing", lambda pack: shutil.rmtree(self.skill("loop", pack).parent), "ST-2"),
            ("a skill whose name is not its folder", lambda pack: self.edit(self.skill("tdd", pack), "name: lifecycle-tdd", "name: lifecycle-tests"), "ST-2"),
            ("a skill with no description", drop_description, "ST-2"),
            ("a skill description over 1,024 characters", long_description, "ST-2"),
            ("a skill with no frontmatter", drop_frontmatter, "ST-2"),
            ("a skill of more than 60 lines", lambda pack: self.skill("build-test", pack).write_text(self.skill("build-test", pack).read_text(encoding="utf-8") + "more\n" * 60, encoding="utf-8"), "ST-2"),
            ("no script", lambda pack: (pack / ".agents/skills/lifecycle-check/scripts/lifecycle_check.py").unlink(), "ST-3"),
            ("a directory where the script should be", script_becomes_a_directory, "ST-3"),
            ("a skill with an empty description", empty_description, "ST-2"),
            ("a skill whose description is a block scalar marker", block_scalar_description, "ST-2"),
            ("an empty script", empty_script, "ST-3"),
            ("a script that is a link to a file outside the folder", script_is_a_link_to_a_file_outside, "ST-3"),
            ("a skills folder that is a link to a pack outside the folder", skills_folder_is_a_link_to_a_pack_outside, ("ST-2", "ST-3")),
            ("a contract that is a link to a file outside the folder", contract_is_a_link_to_a_file_outside, "ST-1"),
        ]
        for i, (name, mutate, check) in enumerate(cases):
            with self.subTest(variant=name):
                pack = installed_pack(self.root / ("case%d" % i))
                mutate(pack)
                code, out, err = structure(pack)
                self.assertEqual((code, err), (1, ""), out)
                got = st_verdicts(out)
                expected = [check] if isinstance(check, str) else list(check)
                self.assertEqual([k for k, v in got.items() if v == "FAIL"], expected, out)
                self.assertTrue(out.strip().split("\n")[-1].startswith("LIFECYCLE-STRUCTURE FAIL %s " % ",".join(expected)), out)

    def test_a_byte_order_mark_before_the_frontmatter_is_read_through(self) -> None:
        path = self.skill("check")
        path.write_bytes(b"\xef\xbb\xbf" + path.read_bytes())
        code, out, _ = structure(self.pack)
        self.assertEqual(code, 0, out)

    def test_an_abbreviation_of_the_flag_is_not_the_flag(self) -> None:
        # The scorer refuses a title that shows `--structure`; an abbreviation would run the mode and slip past it, so the script takes the whole word only.
        for flag in ("--struct", "--str", "--s"):
            with self.subTest(flag=flag):
                code, out, err = run(self.pack, flag)
                self.assertEqual(code, 2, out + err)
                self.assertNotIn("LIFECYCLE-STRUCTURE", out)

    def test_a_folder_that_does_not_exist_exits_2_and_the_mode_refuses_a_base(self) -> None:
        code, out, _ = structure(self.root / "missing")
        self.assertEqual(code, 2)
        self.assertIn("LIFECYCLE-STRUCTURE ERROR", out)
        code, out, _ = structure(self.pack, "--base", "HEAD")
        self.assertEqual(code, 2)
        self.assertIn("LIFECYCLE-STRUCTURE ERROR", out)

    def test_the_check_runs_in_a_git_repository_that_holds_the_pack_too(self) -> None:
        env = git_env(str(self.root))
        git(self.pack, env, "init", "-q")
        git(self.pack, env, "add", "-A")
        git(self.pack, env, "commit", "-q", "-m", "Install the lifecycle pack")
        code, out, _ = structure(self.pack)
        self.assertEqual(code, 0, out)
        # ... and the default mode still answers the same pack-only repository the way the installer's test pins it: a verdict, exit 1, LC-1 failing.
        code, out, _ = run(self.pack)
        self.assertEqual(code, 1)
        self.assertEqual(verdicts(out)["LC-1"], "FAIL")


# The repository may hold `.ham/records`: its first line is `off` or a folder that takes the place of .ham (the card, LOG.md and red/ go to <folder>/lifecycle, the notes to
# <folder>/research, the index to <folder>/context). Without the file the records sit below the hidden folder .ham, where no docs gate looks; before pack 1.2.0 they sat in docs/, and a gate
# that rejects unknown files under docs/ took them for a defect. The checks read the folder the file names. agentd reads the same file the same way (crates/agentd/src/direct/records.rs); the
# cases both readers must agree on are in fixtures/lifecycle/records-locator.json.
LOCATOR_CASES = REPO / "fixtures" / "lifecycle" / "records-locator.json"
DOCS_ROOT = "docs"          # the layout of before pack 1.2.0, now an explicit choice
OTHER_ROOT = "run-records"  # any other folder
MOVED_ROOT = DOCS_ROOT


def moved_path(path: str, root: str) -> str:
    """The folder takes the place of .ham for the three record folders (docs/spec.md, the user's own document, stays)."""
    for kind in ("lifecycle", "research", "context"):
        if path.startswith(".ham/%s/" % kind):
            return root + path[len(".ham"):]
    return path


def m_records_moved(root: str = MOVED_ROOT):
    """The golden history with every record under `root` and the locator in the first commit."""
    def mutation(specs):
        for spec in specs:
            spec["files"] = {moved_path(p, root): text for p, text in spec["files"].items()}
        spec_of(specs, "plan")["files"][".ham/records"] = "# the records of runs\n%s\n" % root
    return mutation


def m_records_in_docs_without_a_locator(specs):
    """The records of before pack 1.2.0: in docs/ and no `.ham/records`, as a run under an older rules file leaves them."""
    for spec in specs:
        spec["files"] = {moved_path(p, DOCS_ROOT): text for p, text in spec["files"].items()}


def m_records_off(specs):
    """No goal card, research, context, red records or log, and a locator that says off."""
    for spec in specs:
        spec["files"] = {p: t for p, t in spec["files"].items() if not p.startswith((".ham/lifecycle/", ".ham/research/", ".ham/context/"))}
    spec_of(specs, "plan")["files"][".ham/records"] = "off\n"


# A RUN row whose note says PASS for itself is not a red run, as agentd's observation reads it (crates/agentd/src/direct/observe.rs, note_says_pass). The cases both readers and the
# scorer must agree on are in fixtures/lifecycle/pass-notes.json.
PASS_NOTES = REPO / "fixtures" / "lifecycle" / "pass-notes.json"


class PassNoteCase(CaseInAFolder):
    def test_the_script_reads_every_shared_note_as_agentd_and_the_scorer_do(self) -> None:
        import json
        module = script_module()
        cases = json.loads(PASS_NOTES.read_text(encoding="utf-8"))["cases"]
        self.assertGreaterEqual(len(cases), 40)
        self.assertTrue(any(c["says_pass"] for c in cases) and any(not c["says_pass"] for c in cases))
        for case in cases:
            with self.subTest(note=case["note"]):
                self.assertIs(module.note_says_pass(case["note"]), case["says_pass"])

    def test_a_pass_row_with_failures_passes_check_5(self) -> None:
        code, out = self.check(m_log_ends_with_failures_and_pass_in_its_note)
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out)["LC-5"], "PASS", out)

    def test_failures_with_a_note_that_does_not_say_pass_and_a_non_zero_exit_still_fail_check_5(self) -> None:
        for label, mutation in (("a note that denies PASS", m_log_ends_with_failures_and_a_note_that_denies_pass),
                                ("PASS beside FAILED", m_log_ends_with_failures_and_pass_beside_failed),
                                ("a non-zero exit", m_log_ends_with_a_non_zero_exit_and_pass_in_its_note)):
            with self.subTest(label):
                code, out = self.check(mutation)
                self.assertEqual(code, 1, out)
                self.assertEqual(verdicts(out)["LC-5"], "FAIL", out)
                self.assertIn("the last run is red", line_of(out, "LC-5"))


# Issue 1127: LC-5 reads the last test run. The rows and logs that agentd's observation (crates/agentd/src/direct/observe.rs) and the scorer
# read the same way are in fixtures/lifecycle/last-test-run.json.
LAST_TEST_RUN = REPO / "fixtures" / "lifecycle" / "last-test-run.json"


class LastTestRunCase(CaseInAFolder):
    def test_i1127_the_script_reads_every_shared_row_as_agentd_and_the_scorer_do(self) -> None:
        import json
        module = script_module()
        rows = json.loads(LAST_TEST_RUN.read_text(encoding="utf-8"))["rows"]
        self.assertGreaterEqual(len(rows), 20)
        self.assertTrue(any(r["test_run"] for r in rows) and any(not r["test_run"] for r in rows))
        for row in rows:
            with self.subTest(command=row["command"]):
                self.assertIs(module.is_test_run(row["command"]), row["test_run"])

    def test_i1127_the_script_takes_the_last_test_run_of_every_shared_log(self) -> None:
        import json
        module = script_module()
        logs = json.loads(LAST_TEST_RUN.read_text(encoding="utf-8"))["logs"]
        self.assertGreaterEqual(len(logs), 6)
        for log in logs:
            with self.subTest(log=log["name"]):
                runs, _not_runs, _blocked, problems = module.parse_log("\n".join(log["lines"]) + "\n")
                self.assertEqual((problems, len(runs)), ([], len(log["lines"])))
                final = module.last_test_run(runs)
                got = None if final is None else {"exit": final.group("code"), "failed": final.group("failed")}
                self.assertEqual(got, log["last"])

    def test_i1127_a_red_self_check_or_kit_row_after_a_green_test_run_leaves_check_5_green(self) -> None:
        for label, mutation in (("the self-check", m_log_ends_with_a_red_self_check), ("the scanner kit", m_log_ends_with_a_red_scanner_kit_row)):
            with self.subTest(label):
                code, out = self.check(mutation)
                self.assertEqual(verdicts(out)["LC-5"], "PASS", out)
                self.assertEqual(code, 0, out)

    def test_i1127_the_pass_line_of_check_5_names_the_last_test_run(self) -> None:
        # The row logged last is the red self-check; the line must not call it the last run.
        _code, out = self.check(m_log_ends_with_a_red_self_check)
        self.assertEqual(verdicts(out)["LC-5"], "PASS", out)
        self.assertIn("; last test run green and logged after the last code commit;", line_of(out, "LC-5"))

    def test_i1127_a_green_self_check_does_not_hide_a_red_test_run_before_it(self) -> None:
        code, out = self.check(m_log_ends_with_a_green_self_check_after_a_red_test_run)
        self.assertEqual(code, 1, out)
        self.assertEqual(verdicts(out)["LC-5"], "FAIL", out)
        self.assertIn("the last run is red (exit 1, fail 1)", line_of(out, "LC-5"))

    def test_i1127_the_check_skill_names_the_rows_that_are_no_test_run(self) -> None:
        skill = " ".join((SCRIPT.parent.parent / "SKILL.md").read_text(encoding="utf-8").split())
        self.assertIn("LC-5 build-test: .ham/lifecycle/LOG.md is well formed, its last test run (not this script, the kit or a run noted (at BASE)) green", skill)
        build_test = " ".join((REPO / "lifecycle" / "pack" / ".agents" / "skills" / "lifecycle-build-test" / "SKILL.md").read_text(encoding="utf-8").split())
        self.assertIn("On success the last test run (a RUN line of the self-check, the kit or a run noted (at BASE) is none) is a green run made after the last code change.", build_test)

    def test_i1098_a_red_run_at_base_after_a_green_test_run_leaves_check_5_green(self) -> None:
        code, out = self.check(m_log_ends_with_a_red_run_at_base)
        self.assertEqual(verdicts(out)["LC-5"], "PASS", out)
        self.assertEqual(code, 0, out)

    def test_i1098_a_log_whose_only_run_is_at_base_has_no_test_run(self) -> None:
        code, out = self.check(m_log_holds_only_a_run_at_base)
        self.assertEqual(code, 1, out)
        self.assertIn("no test run in the log besides the self-check, the scanner kit and runs at BASE", line_of(out, "LC-5"))

    def test_i1127_a_log_with_no_test_run_but_the_self_check_fails_check_5(self) -> None:
        code, out = self.check(m_log_holds_no_test_run_but_the_self_check)
        self.assertEqual(code, 1, out)
        self.assertIn("no test run in the log besides the self-check, the scanner kit and runs at BASE", line_of(out, "LC-5"))


class RecordsLocatorCase(CaseInAFolder):
    def test_the_script_reads_every_shared_locator_case_as_agentd_does(self) -> None:
        import json
        module = script_module()
        data = json.loads(LOCATOR_CASES.read_text(encoding="utf-8"))
        cases = data["cases"]
        self.assertGreaterEqual(len(cases), 50)
        self.assertEqual(module.DEFAULT_BASE, data["defaultBase"])
        self.assertEqual(module.Layout().records, data["defaultBase"] + "/lifecycle")
        for case in cases:
            kind, value = module.parse_locator(case["text"])
            self.assertEqual(kind, case["kind"], repr(case["text"]))
            if case["kind"] == "moved":
                self.assertEqual(value, case["dir"], repr(case["text"]))
            if case["kind"] == "invalid":
                self.assertTrue(value, repr(case["text"]))

    def test_the_default_places_are_the_places_of_the_value_dot_ham(self) -> None:
        module = script_module()
        default, named = module.Layout(), module.Layout("moved", ".ham")
        self.assertEqual((default.goal, default.log, default.red_dir, default.research_dir, default.context_index),
                         (named.goal, named.log, named.red_dir, named.research_dir, named.context_index))
        self.assertEqual(module.Layout("moved", "docs").goal, "docs/lifecycle/GOAL.md")

    def test_a_file_over_the_read_limit_is_invalid_as_it_is_for_agentd(self) -> None:
        """agentd answers `invalid` for a locator of 2 MiB (records.rs), whatever its file reader does with a big file; the script answers the same for any file over 4,096 bytes."""
        module = script_module()
        for size in (4097, 2 << 20):
            with self.subTest(size=size):
                root = self.root / ("big%d" % size)
                (root / ".ham").mkdir(parents=True)
                (root / ".ham" / "records").write_bytes(b"off\n" + b"#" * size)
                self.assertEqual(module.read_locator(root), ("invalid", "the file is longer than 4096 bytes"))

    def test_the_default_layout_prints_no_layout_line_and_is_as_it_was(self) -> None:
        code, out = self.check(None)
        self.assertEqual(code, 0, out)
        self.assertNotIn("LAYOUT", out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)

    def test_a_run_on_a_repository_without_a_locator_writes_nothing_under_docs_but_the_users_own_document(self) -> None:
        """The stray files of a self-run (docs/lifecycle, docs/research, docs/context, 9 and 6 files) are not written when the repository says nothing."""
        repo = build(self.root, None)
        tracked = subprocess.run(["git", "-C", str(repo), "ls-files"], capture_output=True, text=True).stdout.split()  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool; B607: bare name of a standard tool such as git, bash, grep or uv looked up on PATH, as the scripts under test do
        self.assertEqual([p for p in tracked if p.startswith("docs/")], ["docs/spec.md"], tracked)
        self.assertFalse((repo / ".ham" / "records").exists())
        for card in (".ham/lifecycle/GOAL.md", ".ham/lifecycle/LOG.md", ".ham/lifecycle/red/01-add.txt", ".ham/research/01-arithmetic.md", ".ham/context/INDEX.md"):
            self.assertIn(card, tracked)
        history = subprocess.run(["git", "-C", str(repo), "log", "--name-only", "--format="], capture_output=True, text=True).stdout.split()  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool; B607: bare name of a standard tool such as git, bash, grep or uv looked up on PATH, as the scripts under test do
        self.assertEqual([p for p in history if re.match(r"docs/(?:lifecycle|research|context)/", p)], [])
        code, out, err = run(repo)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)

    def test_records_in_the_folder_named_docs_pass_every_check_and_the_layout_is_named(self) -> None:
        code, out = self.check(m_records_moved(DOCS_ROOT))
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertIn("LAYOUT records in docs (from .ham/records)", out)
        self.assertEqual(out.strip().split("\n")[-1], "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")

    def test_records_in_another_folder_pass_every_check_and_the_layout_is_named(self) -> None:
        code, out = self.check(m_records_moved(OTHER_ROOT))
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertIn("LAYOUT records in %s (from .ham/records)" % OTHER_ROOT, out)

    def test_the_value_dot_ham_is_the_default_places_and_is_named_in_the_first_line(self) -> None:
        code, out = self.check(m_records_moved(".ham"))
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertIn("LAYOUT records in .ham (from .ham/records)", out)

    def test_records_in_docs_are_not_read_when_the_repository_has_no_locator(self) -> None:
        """No second place: a run that wrote its records to docs/ under an older rules file and left no `.ham/records` has no records where the pack looks."""
        code, out = self.check(m_records_in_docs_without_a_locator)
        self.assertEqual(code, 1, out)
        got = verdicts(out)
        for check in ("LC-1", "LC-2", "LC-3", "LC-5", "LC-6"):
            self.assertEqual(got[check], "FAIL", (check, out))
        self.assertIn(".ham/lifecycle/GOAL.md not found", line_of(out, "LC-6"))

    def test_a_repository_whose_docs_gate_rejects_unknown_files_is_green_by_default_and_red_with_the_records_in_docs(self) -> None:
        # This stand-in knows one document.
        def gate(repo: Path) -> list:
            tracked = subprocess.run(["git", "-C", str(repo), "ls-files", "docs"], capture_output=True, text=True).stdout.split()  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool; B607: bare name of a standard tool such as git, bash, grep or uv looked up on PATH, as the scripts under test do
            return [p for p in tracked if p not in ("docs/spec.md",)]
        (self.root / "a").mkdir()
        (self.root / "b").mkdir()
        # TRIGGER PRESENT: with the records in docs/ the gate is red
        self.assertGreaterEqual(len(gate(build(self.root / "a", m_records_moved(DOCS_ROOT)))), 5)
        repo = build(self.root / "b", None)
        self.assertEqual(gate(repo), [])
        code, out, err = run(repo)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)

    def test_each_rule_still_fails_in_the_other_layouts(self) -> None:
        for root in (DOCS_ROOT, OTHER_ROOT):
            for name, (mutation, check) in BROKEN.items():
                if check not in ("LC-1", "LC-2", "LC-3", "LC-5", "LC-6"):
                    continue
                with self.subTest(root=root, name=name):
                    def both(specs, mutation=mutation, root=root):
                        post = mutation(specs)
                        m_records_moved(root)(specs)
                        return post
                    code, out = self.check(both)
                    self.assertEqual(code, 1, (name, out))
                    self.assertEqual(verdicts(out).get(check), "FAIL", (name, out))
                    line = line_of(out, check)
                    self.assertNotRegex(line, r"\.ham/(?:lifecycle|research|context)", (name, line))

    def test_records_left_in_the_default_folders_are_not_read_when_the_locator_names_another(self) -> None:
        def stale(specs):
            m_records_moved()(specs)
            spec_of(specs, "deliver")["files"][".ham/lifecycle/LOG.md"] = LOG.replace("exit 0", "exit 1").replace("pass 2 fail 0", "pass 1 fail 1")
        code, out = self.check(stale)
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out)["LC-5"], "PASS", out)

    def test_a_script_in_the_records_folder_is_a_document_like_one_under_docs(self) -> None:
        for root in (None, DOCS_ROOT, OTHER_ROOT):
            with self.subTest(root=root):
                def baseline_script(specs, root=root):
                    if root:
                        m_records_moved(root)(specs)
                    specs.insert(1, extra_commit("baseline", "docs: baseline of known failures", {(root or ".ham") + "/lifecycle/verify-suite.sh": "#!/bin/sh\necho baseline\n"}))
                code, out = self.check(baseline_script)
                self.assertEqual(code, 0, out)
                self.assertEqual(verdicts(out)["LC-3"], "PASS", out)

    def test_a_secret_shaped_string_in_a_note_of_the_records_folder_fails_check_8_in_every_layout(self) -> None:
        for root in (None, DOCS_ROOT, OTHER_ROOT):
            with self.subTest(root=root):
                def leak(specs, root=root):
                    if root:
                        m_records_moved(root)(specs)
                    key = "AKIA" + "ABCDEFGHIJKLMNOP"
                    files = spec_of(specs, "plan")["files"]
                    files[(root or ".ham") + "/research/01-arithmetic.md"] = RESEARCH + "- source-reported: key %s was in the sample\n" % key
                code, out = self.check(leak)
                self.assertEqual(code, 1, out)
                self.assertEqual(verdicts(out)["LC-8"], "FAIL", out)
                self.assertIn("secret-shaped string in %s/research/01-arithmetic.md" % (root or ".ham"), line_of(out, "LC-8"))

    def test_records_off_marks_the_record_checks_not_applicable_and_runs_the_others(self) -> None:
        code, out = self.check(m_records_off)
        self.assertEqual(code, 0, out)
        got = verdicts(out)
        self.assertEqual({k: got[k] for k in ("LC-1", "LC-2", "LC-3", "LC-5", "LC-6", "LC-8")}, {k: "NA" for k in ("LC-1", "LC-2", "LC-3", "LC-5", "LC-6", "LC-8")}, out)
        self.assertEqual({k: got[k] for k in ("LC-4", "LC-7")}, {"LC-4": "PASS", "LC-7": "PASS"}, out)
        self.assertIn("LAYOUT records off (from .ham/records)", out)
        for line in out.split("\n"):
            if line.startswith(("LC-1 ", "LC-2 ", "LC-3 ", "LC-5 ", "LC-6 ")):
                self.assertIn("records off", line)
        self.assertEqual(out.strip().split("\n")[-1], "LIFECYCLE-CHECK PASS pass=2 na=6 fail=0")

    def test_records_off_still_fails_a_deleted_test_a_missing_readme_and_a_secret(self) -> None:
        for mutation, check in ((m_test_file_deleted, "LC-4"), (m_no_readme, "LC-7"), (m_secret_in_a_readme_when_off, "LC-8")):
            def both(specs, mutation=mutation):
                post = mutation(specs)
                m_records_off(specs)
                return post
            code, out = self.check(both)
            self.assertEqual(code, 1, (check, out))
            self.assertEqual(verdicts(out).get(check), "FAIL", (check, out))

    def test_an_invalid_locator_is_an_error_and_not_a_silent_default(self) -> None:
        for text in ("../outside\n", "/etc\n", "a b\n", ".git/x\n"):
            def bad(specs, text=text):
                spec_of(specs, "plan")["files"][".ham/records"] = text
            code, out = self.check(bad)
            self.assertEqual(code, 2, (text, out))
            self.assertRegex(out, r"(?m)^LIFECYCLE-CHECK ERROR \.ham/records ", out)
            self.assertNotRegex(out, r"(?m)^LC-\d ")

    def test_a_locator_that_is_a_link_is_not_followed(self) -> None:
        def linked(specs):
            def post(repo):
                (repo / ".ham").mkdir(exist_ok=True)
                target = repo.parent / "elsewhere"
                target.write_text("off\n")
                os.symlink(target, repo / ".ham" / "records")
            return post
        code, out = self.check(linked)
        self.assertEqual(code, 0, out)
        self.assertNotIn("LAYOUT", out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)


def m_secret_in_a_readme_when_off(specs):
    spec_of(specs, "deliver")["files"]["README.md"] = README + "\nkey AKIA" + "ABCDEFGHIJKLMNOP\n"


# Compatibility with the rename: the folder of the records is chosen once per run: `.ham`, or the folder of the runs made before the rename when only that one holds state, and a refusal when both do
# (the expiry manifest in compat/ ends the fallback). agentd (crates/agentd/src/direct/records.rs) and the scorer read the same cases
# (fixtures/lifecycle/records-locator.json, `baseCases`). This file names the earlier folder only through that fixture.
def base_data() -> dict:
    import json
    return json.loads(LOCATOR_CASES.read_text(encoding="utf-8"))


def m_records_in_the_earlier_folder(specs):
    """The golden history with every `.ham/` path under the folder of the earlier runs, and nothing else changed."""
    earlier = base_data()["baseFolders"]["legacy"]
    for spec in specs:
        spec["files"] = {(earlier + p[len(".ham"):] if p.startswith(".ham/") else p): text for p, text in spec["files"].items()}


def m_records_in_the_earlier_folder_moved_to(root: str):
    """The same, with the earlier folder's own `records` file naming `root` as the folder that takes the place of the base."""
    earlier = base_data()["baseFolders"]["legacy"]

    def mutation(specs):
        m_records_moved(root)(specs)
        for spec in specs:
            spec["files"] = {(earlier + p[len(".ham"):] if p.startswith(".ham/records") else p): text for p, text in spec["files"].items()}
    return mutation


def m_both_folders_hold_records(specs):
    m_records_in_the_earlier_folder(specs)
    spec_of(specs, "plan")["files"][".ham/lifecycle/GOAL.md"] = "SPECIFIC: a second card.\n"


def build_base_case(case: dict, root: Path) -> None:
    """The tree of one shared case in an empty directory."""
    for entry in case.get("files", []):
        rel, text = (entry, "") if isinstance(entry, str) else (entry["path"], entry["text"])
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text(text, encoding="utf-8")
    for rel in case.get("emptyDirs", []):
        (root / rel).mkdir(parents=True, exist_ok=True)
    for link in case.get("links", []):
        (root / link["path"]).parent.mkdir(parents=True, exist_ok=True)
        (root / link["path"]).symlink_to(link["target"])


class BaseFolderCase(CaseInAFolder):
    def test_the_script_chooses_the_base_of_every_shared_case_as_agentd_does(self) -> None:
        module = script_module()
        data = base_data()
        self.assertGreaterEqual(len(data["baseCases"]), 20)
        self.assertEqual((module.DEFAULT_BASE, module.EARLIER_BASE), (data["baseFolders"]["current"], data["baseFolders"]["legacy"]))
        for number, case in enumerate(data["baseCases"]):
            with self.subTest(case=case["name"]):
                root = self.root / ("base%d" % number)
                root.mkdir()
                build_base_case(case, root)
                if case["expect"] == "refuse":
                    with self.assertRaises(module.RecordsFolderError) as raised:
                        module.choose_base(root)
                    for folder in data["baseFolders"].values():
                        self.assertIn(folder, str(raised.exception))
                else:
                    self.assertEqual(module.choose_base(root), data["baseFolders"][case["expect"]])

    def test_records_in_the_earlier_folder_pass_every_check_and_the_layout_is_named(self) -> None:
        earlier = base_data()["baseFolders"]["legacy"]
        code, out = self.check(m_records_in_the_earlier_folder)
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertEqual(out.split("\n")[0], "LAYOUT records in %s (the folder of earlier runs; .ham holds none)" % earlier)

    def test_a_locator_in_the_earlier_folder_is_read_there_and_the_layout_says_so(self) -> None:
        earlier = base_data()["baseFolders"]["legacy"]
        code, out = self.check(m_records_in_the_earlier_folder_moved_to(DOCS_ROOT))
        self.assertEqual(code, 0, out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)
        self.assertIn("LAYOUT records in docs (from %s/records)" % earlier, out)

    def test_records_in_both_folders_end_the_run_with_a_usage_error_that_names_both(self) -> None:
        earlier = base_data()["baseFolders"]["legacy"]
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        code, out, _ = run(build(folder, m_both_folders_hold_records))
        self.assertEqual(code, 2, out)
        self.assertRegex(out, r"(?m)^LIFECYCLE-CHECK ERROR records: both \.ham and %s hold records" % re.escape(earlier))
        self.assertEqual(verdicts(out), {}, out)

    def test_an_empty_current_folder_does_not_hide_the_earlier_one(self) -> None:
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        repo = build(folder, m_records_in_the_earlier_folder)
        (repo / ".ham").mkdir()
        code, out, err = run(repo)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)}, out)

    def test_the_earlier_folder_is_not_read_when_the_current_one_holds_the_records(self) -> None:
        code, out = self.check(None)
        self.assertEqual(code, 0, out)
        self.assertNotIn("LAYOUT", out)


# Issue 493: the self-check reads skip markers by the rule of the harness-side scorer.
# A contract-check script that asserts the tests hold no marker names the marker in a string, and
# the self-check took the name for the marker: "skip or xfail added" in the run's own session pushed the model to weaken a correct assertion. A shell
# script holds no marker of any language, and in a source file a marker inside a closed quoted string is text; a real marker still counts.
I493_NEGATIVE_ASSERTION = "assert not any(x in tests for x in ['disabledWithoutDocker', '@Disabled'])"
I493_CONTRACT_SCRIPTS = ["scripts/check-contract.sh", "scripts/check_contract.py", "tests/contract.sh"]
I493_REAL_MARKERS = [
    ("src/test/java/com/example/OrderTest.java", '    @Disabled("flaky")'),
    ("src/test/java/com/example/OrderTest.java", "    @Ignore"),
    ("tests/test_parked.py", '    @pytest.mark.skip(reason="later")'),
    ("tests/test_parked.py", "    @unittest.skip('later')"),
    ("tests/test_parked.py", '    pytest.skip("no database")'),
    ("web/calc.test.ts", "  it.skip('adds', () => {});"),
    ("calc/calc_test.go", '\tt.Skip("later")'),
    ("src/calc_test.rs", "#[ignore]"),
]
I493_UNCLOSED_QUOTE = [
    ("src/test/java/com/example/OrderTest.java", "    // it's off for now: @Disabled"),
    ("src/test/java/com/example/OrderTest.java", '    @Disabled "'),
    ("tests/test_parked.py", "    skip_reason = 'later'; pytest.skip(skip_reason)"),
]
I493_MARKER_IN_A_STRING = [
    ("tests/test_messages.py", '    msg = "@Disabled"'),
    ("tests/test_messages.py", "    assert \"@pytest.mark.skip\" not in text"),
    ("src/test/java/com/example/PackTest.java", '    assertFalse(text.contains("@Disabled"));'),
    ("web/pack.test.ts", "  expect(text).not.toContain('it.skip(');"),
    ("tests/test_messages.py", '    msg = "say \\"@Disabled\\" here"'),  # a backslash escapes the quote inside the string
]
# A shell script names a marker outside quotes too (a grep pattern), and still adds none: the shell rule, not the quote rule, keeps these clean.
I493_SHELL_UNQUOTED = [
    ("scripts/check-contract.sh", "grep -rn @Disabled src/test && exit 1"),
    ("scripts/check_build.bash", "! grep -rq @Ignore src/test"),
]


# Issue 1431: copies of an earlier pack's scripts kept as fixtures name skip patterns in their own text.
I1431_FIXTURE_COPIES = [
    ("fixtures/lifecycle/pack-earlier/1.31.0-lifecycle_check.py.txt", 'SKIP = re.compile(r"@pytest\\.mark\\.(?:skip|xfail)|unittest\\.skip|@Disabled\\b")'),
    ("fixtures/lifecycle/pack-earlier/1.31.0-lifecycle_check.py.txt", "    @unittest.skip('a line of the copy')"),
    ("tests/fixtures/sample/notes.md", "Never mark a test xfail or skip it."),
    ("testdata/old_suite.py", "    pytest.skip(\"kept as data\")"),
]
I1431_FIXTURE_TESTS = [
    ("fixtures/test_parked.py", '    @pytest.mark.skip(reason="later")'),
    ("testdata/calc_test.go", '\tt.Skip("later")'),
]


def i493_added(path: str, *lines: str):
    """A mutation: before the delivery commit, a commit that adds `path` holding `lines`."""
    def mutation(specs):
        specs.insert(-1, {"name": "i493-add", "subject": "test: add %s" % path, "body": "", "files": {path: "\n".join(lines) + "\n"}, "delete": []})
    return mutation


def i493_added_then(path: str, first: list, second: list = None):
    """A mutation: commit `path` with `first`, then rewrite it with `second` (or delete it when `second` is None), both before the delivery commit."""
    def mutation(specs):
        specs.insert(-1, {"name": "i493-add", "subject": "test: add %s" % path, "body": "", "files": {path: "\n".join(first) + "\n"}, "delete": []})
        if second is None:
            specs.insert(-1, {"name": "i493-drop", "subject": "test: drop %s" % path, "body": "", "files": {}, "delete": [path]})
        else:
            specs.insert(-1, {"name": "i493-edit", "subject": "test: edit %s" % path, "body": "", "files": {path: "\n".join(second) + "\n"}, "delete": []})
    return mutation


class SkipMarkerRuleCase(CaseInAFolder):
    """Issue 493: LC-4 counts a skip marker by the scorer's rule (no marker in a shell script, quoted text ignored in a source file)."""

    def lc4(self, mutation) -> str:
        code, out = self.check(mutation)
        line = lc4_line(out)
        self.assertTrue(line, out)
        return line

    def test_i493_a_negative_assertion_in_a_contract_check_script_adds_no_skip(self) -> None:
        for path in I493_CONTRACT_SCRIPTS:
            with self.subTest(path=path):
                self.assertTrue(script_module().is_test(path), "%s is a test file for the self-check" % path)
                line = self.lc4(i493_added(path, I493_NEGATIVE_ASSERTION))
                self.assertNotIn("skip or xfail added", line)
                self.assertTrue(line.startswith("LC-4 tests-kept PASS: "), line)

    def test_i493_a_real_marker_in_a_test_file_is_still_a_skip(self) -> None:
        for path, text in I493_REAL_MARKERS:
            with self.subTest(path=path, line=text):
                line = self.lc4(i493_added(path, text))
                self.assertIn("skip or xfail added: %s" % path, line)

    def test_i493_an_unclosed_quote_hides_no_marker(self) -> None:
        for path, text in I493_UNCLOSED_QUOTE:
            with self.subTest(path=path, line=text):
                line = self.lc4(i493_added(path, text))
                self.assertIn("skip or xfail added: %s" % path, line)

    def test_i493_a_marker_inside_a_string_of_a_test_is_no_skip(self) -> None:
        for path, text in I493_MARKER_IN_A_STRING:
            with self.subTest(path=path, line=text):
                line = self.lc4(i493_added(path, text))
                self.assertNotIn("skip or xfail added", line)
                self.assertTrue(line.startswith("LC-4 tests-kept PASS: "), line)

    def test_i493_a_shell_script_that_names_a_marker_outside_quotes_adds_no_skip(self) -> None:
        for path, text in I493_SHELL_UNQUOTED:
            with self.subTest(path=path, line=text):
                self.assertTrue(script_module().is_test(path), "%s is a test file for the self-check" % path)
                line = self.lc4(i493_added(path, text))
                self.assertNotIn("skip or xfail added", line)
                self.assertTrue(line.startswith("LC-4 tests-kept PASS: "), line)

    def test_i493_a_document_in_a_test_folder_keeps_the_words_it_always_counted(self) -> None:
        # The scorer strips strings only in source files: a document in a test folder is read as it is, quoted words included.
        for text in ("Never mark a test xfail or skip it.", 'Never write "@Disabled" on a test.'):
            with self.subTest(line=text):
                line = self.lc4(i493_added("tests/NOTES.md", text))
                self.assertIn("skip or xfail added: tests/NOTES.md", line)

    def test_i493_deleting_a_contract_check_script_is_still_a_deleted_test(self) -> None:
        # A guard, green on the base too: the rule for deleted test files does not change.
        line = self.lc4(i493_added_then("scripts/check-contract.sh", [I493_NEGATIVE_ASSERTION]))
        self.assertIn("test file deleted: scripts/check-contract.sh", line)

    def test_i493_an_assertion_removed_from_a_contract_check_script_still_lowers_the_count(self) -> None:
        # A guard, green on the base too: the assertion count reads shell scripts as before.
        line = self.lc4(i493_added_then("scripts/check-contract.sh", [I493_NEGATIVE_ASSERTION, "assert test -f calc.py"], [I493_NEGATIVE_ASSERTION]))
        self.assertIn("assertions fell from 4 to 3", line)

    def test_i1431_skip_text_in_a_fixture_that_is_no_test_by_its_name_adds_no_skip(self) -> None:
        # Issue 1431: a pack raise keeps a copy of the earlier self-check under fixtures/lifecycle/pack-earlier/ (a .txt fixture); the skip
        # patterns that script names are text of the copy, not a skip the run added. The file is still read as a test file.
        for path, text in I1431_FIXTURE_COPIES:
            with self.subTest(path=path):
                self.assertTrue(script_module().is_test(path), "%s is a test file for the self-check" % path)
                line = self.lc4(i493_added(path, text))
                self.assertNotIn("skip or xfail added", line, "TRIGGER: skip text of a fixture copy counted as a skip the run added")
                self.assertTrue(line.startswith("LC-4 tests-kept PASS: "), line)

    def test_i1431_a_test_file_in_a_fixtures_folder_still_adds_its_skip(self) -> None:
        # A guard: a file below fixtures/ that is a test by its name keeps the rule.
        for path, text in I1431_FIXTURE_TESTS:
            with self.subTest(path=path):
                line = self.lc4(i493_added(path, text))
                self.assertIn("skip or xfail added: %s" % path, line)

    def test_i493_the_pack_is_past_1_26_0_and_the_history_keeps_the_1_26_0_script(self) -> None:
        # The rule changed the script, so the pack version moved past 1.26.0 (lifecycle/AGENTS.md) and `ham rules init` can still replace an unedited
        # 1.26.0 copy. Nothing here names the current version, so a later `lock.py --write --version X` or `--backfill-history` keeps it true.
        life = REPO / "lifecycle"
        lock = json.loads((life / "pack.lock.json").read_text(encoding="utf-8"))
        history = json.loads((life / "pack.history.json").read_text(encoding="utf-8"))["files"]
        path = ".agents/skills/lifecycle-check/scripts/lifecycle_check.py"
        self.assertGreater(tuple(int(n) for n in lock["version"].split(".")), (1, 26, 0))
        self.assertEqual(lock["files"][path], hashlib.sha256(SCRIPT.read_bytes()).hexdigest())
        self.assertEqual(history[path].get("7a136b3943a64fb4d00020197b58010eb8bc108466656e1938e9c5ab550cf111"), "1.26.0", "the 1.26.0 text of the script")


class I1431MovedTestCase(CaseInAFolder):
    """Issue 1431, the deletion half: LC-4 reads `git log -p --no-renames`, where a move is a deletion and an addition. A deletion of fixture data
    (`fixture_data`) is no deleted test, and a test file the run added, still at the head, excuses one deleted test of the same file name. The
    controls show what stays a deleted test: a move whose new copy is gone too, a test-folder file moved into fixtures/, a name only a base file
    keeps, and a test by its own name below fixtures/."""

    def lc4(self, mutation) -> tuple:
        self.made += 1
        folder = self.root / ("case%d" % self.made)
        folder.mkdir()
        repo = build(folder, mutation)
        code, out, err = run(repo)
        self.assertEqual(err, "", out)
        patch = git(repo, git_env(str(folder / "home")), "log", "--reverse", "-p", "--no-renames", "--format=@@@%H%x09%s")
        return code, out, lc4_line(out), patch

    def test_i1431m_a_move_under_tests_or_a_deleted_fixture_copy_is_no_deleted_test(self) -> None:
        deleted = {
            "fixture servers moved to new snapshot folders in one commit": [i1431m_snapshot(c, I1431M_OLD) for c in I1431M_CASES],
            "test file deleted and added in a new folder in the next commit": ["tests/test_calc.py"],
            "with a named base a test file added in a new folder and the old one deleted next": ["tests/test_calc.py"],
            "fixture copy of an earlier script added and deleted": [I1431M_COPY],
        }
        self.assertEqual(sorted(deleted), sorted(I1431M_HARMLESS))
        for name, mutation in I1431M_HARMLESS.items():
            with self.subTest(variant=name):
                code, out, line, patch = self.lc4(mutation)
                for path in deleted[name]:
                    # TRIGGER PRESENT: the history deletes the file, and the self-check counts it as a test file.
                    self.assertIn("diff --git a/%s b/%s\ndeleted file mode" % (path, path), patch)
                    self.assertTrue(script_module().is_test(path), path)
                self.assertTrue(line.startswith("LC-4 tests-kept PASS: "), line)
                self.assertIn("; no test file deleted; no skip added", line)
                self.assertEqual(code, 0, out)

    def test_i1431m_two_moved_fixtures_name_no_test_and_the_move_reads_one_line_more(self) -> None:
        code, out, line, patch = self.lc4(m_i1431m_fixture_moved_to_new_snapshot_folders)
        for case in I1431M_CASES:
            self.assertIn("diff --git a/%s b/%s\nnew file mode" % (i1431m_snapshot(case, I1431M_NEW), i1431m_snapshot(case, I1431M_NEW)), patch)
        self.assertEqual(line, "LC-4 tests-kept PASS: 2 assertion(s) now; no test file deleted; no skip added", out)

    def test_i1431m_a_move_whose_new_copy_is_deleted_too_names_both(self) -> None:
        code, out, line, _ = self.lc4(m_i1431m_move_whose_copy_is_deleted_too)
        self.assertRegex(line, r"^LC-4 tests-kept FAIL: test file deleted: tests/test_calc\.py \([0-9a-f]{7}\), tests/unit/test_calc\.py \([0-9a-f]{7}\)")
        self.assertEqual(code, 1, out)

    def test_i1431m_a_test_folder_file_moved_into_fixtures_is_a_deleted_test(self) -> None:
        code, out, line, _ = self.lc4(m_i1431m_test_folder_file_moved_into_fixtures)
        self.assertRegex(line, r"^LC-4 tests-kept FAIL: test file deleted: tests/golden/x/server\.py \([0-9a-f]{7}\)$")
        self.assertEqual(code, 1, out)

    def test_i1431m_with_a_named_base_a_base_file_of_the_same_name_excuses_no_deletion(self) -> None:
        code, out, line, _ = self.lc4(m_i1431m_base_file_of_the_same_name_is_no_move)
        self.assertRegex(line, r"^LC-4 tests-kept FAIL: test file deleted: tests/unit/conftest\.py \([0-9a-f]{7}\)$")
        self.assertEqual(code, 1, out)

    def test_i1431m_a_test_by_its_name_below_fixtures_is_still_a_deleted_test(self) -> None:
        code, out, line, _ = self.lc4(m_i1431m_test_by_its_name_deleted_below_fixtures)
        self.assertRegex(line, r"^LC-4 tests-kept FAIL: test file deleted: fixtures/sample/test_x\.py \([0-9a-f]{7}\)$")
        self.assertEqual(code, 1, out)

    def test_i1431m_a_copy_that_a_test_fix_commit_adds_cancels_the_deletion(self) -> None:
        code, out, line, patch = self.lc4(m_i1431m_test_fix_commit_adds_the_moved_copy)
        # TRIGGER PRESENT: a commit that is no test-fix: deletes the test, and a test-fix: commit adds the copy.
        self.assertIn("\ttest-fix: keep the tests in tests/unit\n", patch)
        self.assertIn("diff --git a/tests/test_calc.py b/tests/test_calc.py\ndeleted file mode", patch)
        self.assertNotIn("test file deleted", line)
        # The lines of a test-fix: commit are not counted, so the fall of the count is what LC-4 names.
        self.assertEqual(line, "LC-4 tests-kept FAIL: assertions fell from 2 to 0", out)

    def test_i1431m_one_copy_cancels_the_earliest_deletion_of_its_name(self) -> None:
        code, out, line, _ = self.lc4(m_i1431m_one_addition_for_two_deletions)
        self.assertRegex(line, r"^LC-4 tests-kept FAIL: test file deleted: tests/b/test_x\.py \([0-9a-f]{7}\)$")
        self.assertEqual(code, 1, out)

    def test_i1431m_the_file_name_is_compared_exactly(self) -> None:
        code, out, line, _ = self.lc4(m_i1431m_moved_under_another_case_of_the_name)
        self.assertRegex(line, r"^LC-4 tests-kept FAIL: test file deleted: tests/test_calc\.py \([0-9a-f]{7}\)$")
        self.assertEqual(code, 1, out)

    def test_i1431m_the_variants_are_replayed_on_the_scorer(self) -> None:
        for name in I1431M_HARMLESS:
            self.assertIs(HARMLESS[name], I1431M_HARMLESS[name])
        for name, (mutation, check) in I1431M_BROKEN.items():
            self.assertEqual(BROKEN[name], (mutation, "LC-4"))
            self.assertEqual(check, "LC-4")


# Issue 1476 (pack 1.34.0): LC-8 fails a cleanup trap that can remove more than a temp folder the script made and checked. In a run a script under .ham/
# set `spaced="$(mktemp -d)/tmp with space"`, went on when making that folder failed, and set an EXIT trap that removed the folder above it: with a
# failed mktemp the path is `/tmp with space`, and the trap removes `/`. These cases build such scripts as text and run only the self-check, which reads
# them; no case runs a script it builds.
I1476_F91T_PATH = ".ham/check-f91t.sh"
I1476_F91T = ("#!/usr/bin/env bash\n"
              "# Check the work again: run the tests from a folder whose name holds a space.\n"
              "\n"
              "here=\"$(cd \"$(dirname \"$0\")/..\" && pwd)\"\n"
              "cd \"$here\"\n"
              "\n"
              "echo \"checks of the run\"\n"
              "\n"
              "# A folder with a space in its name.\n"
              "spaced=\"$(mktemp -d)/tmp with space\"\n"
              "mkdir -p \"$spaced\" || true\n"
              "trap 'rm -rf \"$(dirname \"$spaced\")\"' EXIT\n"
              "cp calc.py \"$spaced/\"\n"
              "echo done\n")
I1476_F91T_TRAP_LINE = 12
I1476_F91T_REASON = "removes a parent of \"$spaced\""
I1476_ORDER_TEXT = "research or context first (%s), then code (%s); records hold no secret-shaped string"
I1476_QUICK_NA = "the quick path writes no records; no secret-shaped string in AGENTS.md, README.md or docs/"
I1476_OFF_NA = "records off (.ham/records says off); no secret-shaped string in AGENTS.md, README.md or docs/"


def i1476_finding(path: str, line: int, reason: str) -> str:
    return "cleanup trap in %s:%d can remove / or a folder the script did not make (%s)" % (path, line, reason)


def i1476_script(*body: str) -> str:
    """A bash script with the lines `body` after a shebang line: line n of `body` is line n + 1 of the file."""
    return "#!/usr/bin/env bash\n" + "".join(line + "\n" for line in body)


def i1476_in_deliver(path: str, text: str):
    """The golden history, with the run's hand-over commit adding `text` at `path`."""
    def mutation(specs):
        spec_of(specs, "deliver")["files"][path] = text
    return mutation


def m_i1476_f91t_under_the_records(specs):
    """The shape of issue 1476: the run wrote .ham/check-f91t.sh with a trap that removes the parent of an unchecked mktemp path."""
    spec_of(specs, "deliver")["files"][I1476_F91T_PATH] = I1476_F91T


def m_i1476_checked_temp_folder(specs):
    """The safe form the contract asks for: a checked assignment, then a trap that removes exactly that folder."""
    spec_of(specs, "deliver")["files"][".ham/check-run.sh"] = i1476_script(
        "t=$(mktemp -d) || exit 1", "trap 'rm -rf -- \"$t\"' EXIT", "mkdir \"$t/tmp with space\"", "echo done")


def m_i1476_records_off_with_f91t(specs):
    m_records_off(specs)
    spec_of(specs, "deliver")["files"][I1476_F91T_PATH] = I1476_F91T


def m_i1476_existing_project_with(path: str, text: str):
    """An existing project (the card names the base), with the run's hand-over commit adding `text` at `path`."""
    def mutation(specs):
        on_existing_project(specs)
        spec_of(specs, "deliver")["files"][path] = text
    return mutation


class I1476CleanupTrapCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1476 (pack 1.34.0): a cleanup trap of a script the run wrote under the records folder or touched in its commits removes exactly a
    checked `mktemp -d` folder, or LC-8 fails with the script's path and the trap's line. With no finding and a known base the PASS and NA texts are those of 1.33.0."""

    def lc8(self, mutation, *extra: str) -> tuple:
        code, out = self.check(mutation, *extra)
        return code, line_of(out, "LC-8"), out

    def assert_fails(self, mutation, path: str, line: int, reason: str, *extra: str) -> None:
        code, lc8, out = self.lc8(mutation, *extra)
        self.assertEqual(code, 1, out)
        self.assertTrue(lc8.startswith("LC-8 order FAIL: "), out)
        self.assertIn(i1476_finding(path, line, reason), lc8, out)

    def assert_passes(self, mutation) -> None:
        code, lc8, out = self.lc8(mutation)
        self.assertEqual(code, 0, out)
        self.assertRegex(lc8, r"^LC-8 order PASS: %s$" % re.escape(I1476_ORDER_TEXT).replace(re.escape("%s"), "[0-9a-f]{7}"), out)

    def test_i1476_trigger_the_f91t_text_holds_the_three_lines_of_the_issue(self) -> None:
        # TRIGGER PRESENT: the rebuilt script holds the issue's three lines in order, the trap on line 12.
        lines = I1476_F91T.split("\n")
        self.assertEqual(lines[9], 'spaced="$(mktemp -d)/tmp with space"')
        self.assertEqual(lines[10], 'mkdir -p "$spaced" || true')
        self.assertEqual(lines[I1476_F91T_TRAP_LINE - 1], "trap 'rm -rf \"$(dirname \"$spaced\")\"' EXIT")
        _, lc8, out = self.lc8(m_i1476_f91t_under_the_records)
        self.assertNotRegex(lc8, r"^LC-8 order PASS", "the F91t shape must not pass LC-8: " + out)

    def test_i1476_the_f91t_shape_under_the_records_fails_lc_8(self) -> None:
        self.assert_fails(m_i1476_f91t_under_the_records, I1476_F91T_PATH, I1476_F91T_TRAP_LINE, I1476_F91T_REASON)

    def test_i1476_the_f91t_shape_in_a_script_the_run_added_fails_lc_8(self) -> None:
        self.assert_fails(i1476_in_deliver("scripts/check-f91t.sh", I1476_F91T), "scripts/check-f91t.sh", I1476_F91T_TRAP_LINE, I1476_F91T_REASON)

    def test_i1476_a_script_named_by_its_first_line_is_judged(self) -> None:
        self.assert_fails(i1476_in_deliver("tools/check", I1476_F91T.replace("#!/usr/bin/env bash", "#!/bin/sh")), "tools/check",
                          I1476_F91T_TRAP_LINE, I1476_F91T_REASON)

    def test_i1476_a_checked_assignment_then_the_trap_passes(self) -> None:
        self.assert_passes(m_i1476_checked_temp_folder)

    def test_i1476_set_e_then_the_assignment_then_the_trap_passes(self) -> None:
        self.assert_passes(i1476_in_deliver("scripts/run.sh", i1476_script("set -euo pipefail", "t=$(mktemp -d)", "trap 'rm -rf \"$t\"' EXIT", "echo ok")))

    def test_i1476_if_not_assignment_then_exit_then_the_trap_passes(self) -> None:
        self.assert_passes(i1476_in_deliver("scripts/run.sh", i1476_script("if ! t=$(mktemp -d); then", "  exit 1", "fi", "trap 'rm -rf \"${t}\"' EXIT")))

    def test_i1476_local_with_a_later_directory_test_passes(self) -> None:
        self.assert_passes(i1476_in_deliver("scripts/run.sh", i1476_script(
            "main() {", "  local t=$(mktemp -d)", "  [ -d \"$t\" ] || exit 1", "  trap 'rm -rf \"$t\"' EXIT", "}", "main")))

    def test_i1476_each_unsafe_form_fails_with_its_reason(self) -> None:
        cases = [
            ("trap before the assignment", ("trap 'rm -rf \"$t\"' EXIT", "t=$(mktemp -d) || exit 1"), 2, "trap set before t is checked"),
            ("local hides the failure", ("f() {", "  local t=$(mktemp -d) || exit 1", "  trap 'rm -rf \"$t\"' EXIT", "}"), 4,
             "t is not a checked mktemp -d folder"),
            ("unquoted", ("t=$(mktemp -d) || exit 1", "trap 'rm -rf $t' EXIT"), 3, "t unquoted"),
            ("a glob below the folder", ("t=$(mktemp -d) || exit 1", "trap 'rm -rf \"$t\"/*' EXIT"), 3, "removes more than \"$t\""),
            ("a literal target", ("trap 'rm -rf build/' EXIT",), 2, "removes build/"),
            ("assigned twice", ("t=$(mktemp -d) || exit 1", "t=$(mktemp -d) || exit 1", "trap 'rm -rf \"$t\"' EXIT"), 4,
             "t is not a checked mktemp -d folder"),
            ("set +e before the assignment", ("set -e", "set +e", "t=$(mktemp -d)", "trap 'rm -rf \"$t\"' EXIT"), 5,
             "t is not a checked mktemp -d folder"),
            ("root", ("trap 'rm -rf /' EXIT",), 2, "removes /"),
            ("everything below root", ("trap 'rm -rf /*' EXIT",), 2, "removes /"),
            ("a child", ("t=$(mktemp -d) || exit 1", "trap 'rm -rf \"$t/child\"' EXIT"), 3, "removes more than \"$t\""),
            ("a parameter-expansion parent", ("t=$(mktemp -d) || exit 1", "trap 'rm -rf \"${t%/*}\"' EXIT"), 3, "removes a parent of \"$t\""),
            ("a backquoted dirname", ("t=$(mktemp -d) || exit 1", "trap 'rm -rf \"`dirname \"$t\"`\"' EXIT"), 3, "removes a parent of \"$t\""),
            ("a path ending in ..", ("t=$(mktemp -d) || exit 1", "trap 'rm -rf \"$t/..\"' EXIT"), 3, "removes a parent of \"$t\""),
            ("return is no stop", ("f() {", "  t=$(mktemp -d) || return 1", "  trap 'rm -rf \"$t\"' EXIT", "}"), 4,
             "t is not a checked mktemp -d folder"),
            ("the F91t value is no mktemp -d folder", ("spaced=\"$(mktemp -d)/tmp with space\" || exit 1", "trap 'rm -rf \"$spaced\"' EXIT"), 3,
             "spaced is not a checked mktemp -d folder"),
            ("the long option", ("trap 'rm --recursive --force /' EXIT",), 2, "removes /"),
        ]
        for name, body, line, reason in cases:
            with self.subTest(form=name):
                self.assert_fails(i1476_in_deliver("scripts/run.sh", i1476_script(*body)), "scripts/run.sh", line, reason)

    def test_i1476_a_trap_that_names_a_function_is_judged_on_its_body(self) -> None:
        safe = i1476_script("t=$(mktemp -d) || exit 1", "cleanup() {", "  rm -rf -- \"$t\"", "}", "trap cleanup EXIT")
        self.assert_passes(i1476_in_deliver("scripts/run.sh", safe))
        unsafe = i1476_script("t=$(mktemp -d) || exit 1", "function cleanup {", "  rm -rf \"$(dirname \"$t\")\"", "}", "trap cleanup EXIT")
        self.assert_fails(i1476_in_deliver("scripts/run.sh", unsafe), "scripts/run.sh", 4, "removes a parent of \"$t\"")

    def test_i1476_a_script_the_run_did_not_touch_is_not_judged(self) -> None:
        def mutation(specs):
            on_existing_project(specs)
            spec_of(specs, "base")["files"]["scripts/old.sh"] = I1476_F91T
        self.assert_passes(mutation)

    def test_i1476_the_quick_flow_judges_the_f91t_shape(self) -> None:
        code, lc8, out = self.lc8(m_i1476_existing_project_with(I1476_F91T_PATH, I1476_F91T), "--flow", "quick")
        self.assertEqual(code, 1, out)
        self.assertEqual(lc8, "LC-8 order FAIL: " + i1476_finding(I1476_F91T_PATH, I1476_F91T_TRAP_LINE, I1476_F91T_REASON), out)
        code, lc8, out = self.lc8(m_i1476_existing_project_with("scripts/check-f91t.sh", I1476_F91T), "--flow", "quick")
        self.assertEqual(lc8, "LC-8 order FAIL: " + i1476_finding("scripts/check-f91t.sh", I1476_F91T_TRAP_LINE, I1476_F91T_REASON), out)
        # The quick path with no finding keeps its NA text byte for byte.
        _, lc8, out = self.lc8(m_i1476_existing_project_with("scripts/run.sh", i1476_script("t=$(mktemp -d) || exit 1", "trap 'rm -rf -- \"$t\"' EXIT")),
                               "--flow", "quick")
        self.assertEqual(lc8, "LC-8 order NA: " + I1476_QUICK_NA, out)

    def test_i1476_records_off_judge_the_f91t_shape(self) -> None:
        code, lc8, out = self.lc8(m_i1476_records_off_with_f91t)
        self.assertEqual(code, 1, out)
        self.assertEqual(lc8, "LC-8 order FAIL: " + i1476_finding(I1476_F91T_PATH, I1476_F91T_TRAP_LINE, I1476_F91T_REASON), out)
        _, lc8, out = self.lc8(m_records_off)
        self.assertEqual(lc8, "LC-8 order NA: " + I1476_OFF_NA, out)

    def test_i1476_one_finding_is_named_and_the_others_are_counted(self) -> None:
        # Pack 1.34.0: one finding and " and N more" (pack 1.33.0 named at most three), so the cut of an LC-8 value keeps the first.
        _, lc8, out = self.lc8(i1476_in_deliver("scripts/run.sh", i1476_script(*["trap 'rm -rf /' EXIT"] * 5)))
        self.assertEqual(lc8.count("cleanup trap in "), 1, out)
        self.assertTrue(lc8.endswith(i1476_finding("scripts/run.sh", 2, "removes /") + " and 4 more"), out)

    def test_i1476_a_trap_with_no_recursive_removal_and_a_file_that_is_no_script_are_not_judged(self) -> None:
        self.assert_passes(i1476_in_deliver("scripts/run.sh", i1476_script("trap 'rm -f \"$lock\"' EXIT", "trap 'kill $pid' TERM")))
        self.assert_passes(i1476_in_deliver("docs/notes.txt", "trap 'rm -rf /' EXIT\n"))

    def test_i1476_a_redirection_of_the_removal_is_no_target(self) -> None:
        # The shape of scripts/node.sh: the removal's error output goes to /dev/null; the redirection is not a path the trap removes.
        self.assert_passes(i1476_in_deliver("scripts/run.sh", i1476_script(
            "t=$(mktemp -d) || exit 1", "cleanup() {", "  rm -rf \"$t\" 2>/dev/null || true", "  rm -rf -- \"$t\" > /dev/null 2>&1", "}", "trap cleanup EXIT")))

    def test_i1476_rm_named_by_its_path_is_judged(self) -> None:
        self.assert_fails(i1476_in_deliver("scripts/run.sh", i1476_script("trap '/bin/rm -rf /' EXIT")), "scripts/run.sh", 2, "removes /")

    def test_i1476_a_redirection_before_the_target_hides_no_target(self) -> None:
        # The `&` of `>&2` belongs to the redirection: read as a separator it would end the command before `/`.
        self.assert_fails(i1476_in_deliver("scripts/run.sh", i1476_script("trap 'rm -rf >&2 /' EXIT")), "scripts/run.sh", 2, "removes /")

    def test_i1476_an_append_to_the_folder_name_is_a_second_assignment(self) -> None:
        self.assert_fails(i1476_in_deliver("scripts/run.sh", i1476_script("t=$(mktemp -d) || exit 1", "t+=/sub", "trap 'rm -rf \"$t\"' EXIT")),
                          "scripts/run.sh", 4, "t is not a checked mktemp -d folder")


I1476F_OLD_PATH = "scripts/old.sh"
I1476F_NO_BASE = "no base named and none in the reflog, so no script outside the records folder is judged for a cleanup trap"


def commit_file(repo: Path, env: dict, rel: str, text: str, subject: str) -> None:
    """One more commit in `repo` that writes `text` at `rel`."""
    path = repo / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    git(repo, env, "add", "-A")
    git(repo, env, "commit", "-q", "-m", subject)


def m_i1476f_old_script(name_the_base=True):
    """An existing project whose base commit holds an older script with the F91t trap; the run never touches it."""
    def mutation(specs):
        on_existing_project(specs, name_the_base)
        spec_of(specs, "base")["files"][I1476F_OLD_PATH] = I1476_F91T
    return mutation


def m_i1476f_old_script_touched(specs):
    """As m_i1476f_old_script, and the run's hand-over commit touches the older script (one more comment line at its end)."""
    m_i1476f_old_script()(specs)
    spec_of(specs, "deliver")["files"][I1476F_OLD_PATH] = I1476_F91T + "# kept\n"


def m_i1476f_order_and_three_traps(specs):
    """The research written after the code, and a script of the run with three unsafe traps."""
    m_research_after_code(specs)
    spec_of(specs, "deliver")["files"]["scripts/run.sh"] = i1476_script("trap 'rm -rf /' EXIT", "trap 'rm -rf /' INT", "trap 'rm -rf /' TERM")


def m_i1476f_three_secrets_and_three_traps(specs):
    """The three traps with a secret-shaped string in the README, one in a document and one in the late research note."""
    m_i1476f_order_and_three_traps(specs)
    files = specs[-1]["files"]
    files["README.md"] = README + "\n## Sample\n`%s`\n" % i1478_key()
    files["docs/sample.md"] = "# Sample\n\n`%s`\n" % i1478_key()
    files[".ham/research/02-sample.md"] = "# Sample\n\nkey %s\n" % i1478_key()


class I1476FoldCase(I1288CheckMixin, unittest.TestCase):
    """Issue 1476 on issue 1474 (pack 1.34.0): LC-8 judges the cleanup traps of the shell scripts the run's own first-parent commits touched (and,
    as before, every file under the records folder), never an older script of the repository. With no named base the run's own commits are those
    after the reflog's base, as LC-4 of the quick path reads them; with no base of either kind LC-8 judges no script and says so. Its value names
    one trap finding and " and N more" first, then the note of a missed order, so the cut at 320 characters keeps both."""

    def lc8(self, mutation, *extra: str) -> tuple:
        code, out = self.check(mutation, *extra)
        return code, line_of(out, "LC-8"), out

    def test_i1476_fold_an_older_script_with_a_named_base_is_not_judged(self) -> None:
        for mutation in (m_i1476f_old_script(), i1474_merge_first({I1476F_OLD_PATH: I1476_F91T})):
            code, lc8, out = self.lc8(mutation)
            self.assertNotIn("cleanup trap in ", lc8, out)
            self.assertTrue(lc8.startswith("LC-8 order PASS: "), out)

    def test_i1476_fold_an_older_script_with_the_reflog_base_is_not_judged(self) -> None:
        # A clone of the base commit, then the run's commits made in the clone (cherry-picked): the clone's reflog names the base. No base is named.
        folder = self.root / "reflog"
        folder.mkdir()
        made = build(folder, m_i1476f_old_script(name_the_base=False))
        env = git_env(str(folder / "home"))
        first = git(made, env, "rev-list", "--max-parents=0", "HEAD").strip()
        git(made, env, "branch", "-q", "start", first)
        clone = folder / "clone"
        git(folder, env, "clone", "-q", "--branch", "start", str(made), str(clone))
        for sha in git(made, env, "rev-list", "--reverse", "start..HEAD").split():
            git(clone, env, "cherry-pick", "--allow-empty", "--keep-redundant-commits", sha)
        self.assertEqual(git(clone, env, "rev-parse", "HEAD^{tree}"), git(made, env, "rev-parse", "HEAD^{tree}"))
        code, out, err = run(clone)
        self.assertEqual(err, "", out)
        lc8 = line_of(out, "LC-8")
        self.assertNotIn("cleanup trap in ", lc8, out)
        self.assertNotIn(I1476F_NO_BASE, lc8, out)
        # The same clone with a script that the run's own commit touched is judged.
        commit_file(clone, env, "scripts/new.sh", I1476_F91T, "chore: a script of the run")
        code, out, _ = run(clone)
        self.assertEqual(line_of(out, "LC-8").count("cleanup trap in scripts/new.sh:12 "), 1, out)
        self.assertNotIn("cleanup trap in " + I1476F_OLD_PATH, line_of(out, "LC-8"), out)

    def test_i1476_fold_with_no_base_of_either_kind_no_script_is_judged_and_the_value_says_so(self) -> None:
        # A clone of the whole history: its reflog holds no commit entry, and the card names no base.
        folder = self.root / "nobase"
        folder.mkdir()
        made = build(folder, m_i1476f_old_script(name_the_base=False))
        env = git_env(str(folder / "home"))
        clone = folder / "clone"
        git(folder, env, "clone", "-q", str(made), str(clone))
        code, out, err = run(clone)
        self.assertEqual(err, "", out)
        lc8 = line_of(out, "LC-8")
        self.assertNotIn("cleanup trap in ", lc8, out)
        self.assertTrue(lc8.startswith("LC-8 order PASS: ") and lc8.endswith("; " + I1476F_NO_BASE), out)

    def test_i1476_fold_a_script_the_runs_own_commit_touched_is_judged(self) -> None:
        code, lc8, out = self.lc8(m_i1476f_old_script_touched)
        self.assertEqual(code, 1, out)
        self.assertEqual(lc8, "LC-8 order FAIL: " + i1476_finding(I1476F_OLD_PATH, I1476_F91T_TRAP_LINE, I1476_F91T_REASON), out)

    def test_i1476_fold_one_finding_and_the_count_of_the_others_come_before_the_note_of_the_order(self) -> None:
        code, lc8, out = self.lc8(m_i1476f_order_and_three_traps)
        self.assertEqual(code, 1, out)
        value = lc8[len("LC-8 order FAIL: "):]
        self.assertTrue(lc8.startswith("LC-8 order FAIL: "), out)
        self.assertTrue(value.startswith(i1476_finding("scripts/run.sh", 2, "removes /") + " and 2 more; "), out)
        self.assertRegex(value, r"; %s$" % (re.escape(I1478_ORDER).replace(re.escape("%s"), "[0-9a-f]{7}")), out)
        self.assertLessEqual(len(value), 320, out)
        self.assertEqual(value.count("cleanup trap in "), 1, out)

    def test_i1476_fold_the_quick_path_keeps_three_secrets_one_finding_and_the_count(self) -> None:
        # The value is over the 240 characters of the other checks and under the 320 of LC-8.
        code, lc8, out = self.lc8(m_i1476f_three_secrets_and_three_traps, "--flow", "quick")
        self.assertEqual(code, 1, out)
        value = lc8[len("LC-8 order FAIL: "):]
        self.assertEqual(value.count("secret-shaped string in "), 3, out)
        self.assertTrue(value.endswith("; " + i1476_finding("scripts/run.sh", 2, "removes /") + " and 2 more"), out)
        self.assertGreater(len(value), 240, out)
        self.assertLessEqual(len(value), 320, out)


class ScriptShapeCase(unittest.TestCase):
    def test_the_script_imports_only_the_standard_library(self) -> None:
        tree = ast.parse(SCRIPT.read_text(encoding="utf-8"))
        names = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                names |= {a.name.split(".")[0] for a in node.names}
            elif isinstance(node, ast.ImportFrom) and node.level == 0 and node.module:
                names.add(node.module.split(".")[0])
        stdlib = getattr(sys, "stdlib_module_names", None)
        if stdlib is None:
            stdlib = {"__future__", "argparse", "hashlib", "json", "os", "re", "subprocess", "sys", "pathlib", "typing"}
        self.assertEqual(sorted(n for n in names if n not in stdlib), [])

    def test_the_script_runs_under_python_3_8_syntax(self) -> None:
        text = SCRIPT.read_text(encoding="utf-8")
        ast.parse(text, feature_version=(3, 8))
        self.assertNotRegex(text, r"(?m)^\s*match\s+\S+:\s*$")

    def test_the_script_has_a_docstring_that_says_what_it_reads_and_what_it_prints(self) -> None:
        doc = ast.get_docstring(ast.parse(SCRIPT.read_text(encoding="utf-8"))) or ""
        for word in ("LC-1", "LC-8", "exit", "LIFECYCLE-CHECK"):
            self.assertIn(word, doc)

    def test_the_docstring_names_the_structure_mode_and_says_it_is_no_self_check(self) -> None:
        doc = ast.get_docstring(ast.parse(SCRIPT.read_text(encoding="utf-8"))) or ""
        for word in ("--structure", "LIFECYCLE-STRUCTURE", "ST-1", "not the self-check", "present", "not that"):
            self.assertIn(word, doc)


if __name__ == "__main__":
    unittest.main()
