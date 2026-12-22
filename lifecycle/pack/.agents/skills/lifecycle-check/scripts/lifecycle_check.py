#!/usr/bin/env python3
"""lifecycle_check.py: check your own lifecycle records before your last message.

It reads the records this repository holds (the goal card, research notes, the context index, red records, the run log, the project
AGENTS.md and README) and the git history, and prints one line per check:

  LC-1 research    .ham/research/*.md: Question, Sources, Findings with labels, Decision (a heading inside a fenced code block is none)
  LC-2 context     .ham/context/INDEX.md: origin, date, sha256, licence per row the run added or changed; hashes recompute; size caps
  LC-3 red-first   .ham/lifecycle/red/*.txt: a failing run kept for each behavior; a test-only commit before the first code commit, among the run's own first-parent commits
  LC-4 tests-kept  no test file deleted, no skip added (a guarded NOT RUN: skip call is named), no assertions lost: with a base, none below its level
                   and none but the run's own; with none, none below the peak ("test-fix:" commits are exempt)
  LC-5 build-test  .ham/lifecycle/LOG.md: well formed, last test run green (this script, the scanner kit and a run noted (at BASE) are no test run), written after the last code commit, no uncommitted code
  LC-6 loop        .ham/lifecycle/GOAL.md: five labelled lines and numbered checks that name a command; a BLOCKED ending names what is missing
  LC-7 delivery    root AGENTS.md (build and test, unless your own is unchanged), README.md (run), last commit message (what, why, evidence); a goal
                   card that says to write no AGENTS.md asks for no root file and fails when the run wrote one; a card check that limits the changed
                   paths notes an untouched README.md
  LC-8 order       research or context before the first code commit; no secret-shaped string in the records; no cleanup trap that removes more than a checked temp folder

The records sit in the places named above unless the repository holds `.ham/records`: its first line is `off` or a folder that takes the place of .ham (the records are then in
<folder>/lifecycle, <folder>/research and <folder>/context; the value docs gives the layout the pack had before 1.2.0). With a folder the script reads those places and prints a first line `LAYOUT records in <folder> (from .ham/records)`;
with `off` it prints `LAYOUT records off (from .ham/records)`, marks the checks that need a record `NA: records off` and runs the others; any other value is
`LIFECYCLE-CHECK ERROR .ham/records ...` and exit 2. The folder is chosen once: `.ham`, or the folder of earlier runs when only that one holds records (the first line then reads
`LAYOUT records in <folder> (the folder of earlier runs; .ham holds none)` and its `records` file is read in place of `.ham/records`); when both hold records the line is
`LIFECYCLE-CHECK ERROR records: both .ham and <folder> hold records ...` and the exit code is 2.

A first line `FLOW <quick|full> (<why>)` names the flow checked: the `Flow:` last line of your last commit, or `--flow`; else the eight steps.
The quick path writes no records: LC-1, 2, 3, 5 and 6 are NA, LC-4 judges the run's commits (after the base below, else the reflog's; NA with none),
LC-7 wants AGENTS.md or README.md and a commit body with evidence, LC-8 scans AGENTS.md, README.md and docs/ for secrets.
LC-3 and LC-8 judge commit order over the run's own first-parent commits (`git rev-list --first-parent HEAD ^<base>`): a branch a merge brought in adds no code, test or note to it.
LC-8 judges the cleanup traps of the files under the records folder and of the shell scripts the run's own first-parent commits touched (after the base, else the reflog's;
with neither, no script outside the records folder, and its value says so); it names the ordering problem first, then one trap finding and "and N more".

Each line reads `LC-n <name> PASS|FAIL|NA: <measured value>`. The last line reads `LIFECYCLE-CHECK PASS|FAIL ... pass=N na=N fail=N`.
A root AGENTS.md that names scripts/dox_lint.py under Verification adds `DOX-LINT PASS|FAIL|NA ...` before it, in no check: the repository's
scripts/dox_lint.py runs when it is there, else the pack's copy, and the line says which.
The exit code is 0 when no check failed, 1 when one did, 2 when the directory is not a git repository. The script writes nothing; it runs
git, and runs the repository's own scripts/dox_lint.py when the root AGENTS.md names it (else the pack's copy).
It checks records, not the quality of the work: a pass does not show that the code is right.

The checks judge the whole history unless you name where your work started. On an existing project, write "Base commit: <hash>" (the output
of git rev-parse HEAD before your first change) in .ham/lifecycle/GOAL.md, or pass `--base REF`: commits reachable from that commit are left out.

Usage: lifecycle_check.py [--repo DIR] [--base REF] [--flow auto|quick|full]      (default repo: the current directory; default flow: auto)

`--structure` is a separate mode that needs no records and no git: it checks that the pack itself is installed in DIR (the repository named by --repo, default
the current directory). It prints `ST-1 contract`, `ST-2 skills` and `ST-3 script` lines and a last line `LIFECYCLE-STRUCTURE PASS|FAIL ... pass=N fail=N`, and exits
0, 1, or 2 when DIR is not a directory. It is for installing the pack, and it is not the self-check: it reads none of the records of a run, so run the
default mode before your last message. A PASS says the files are present, inside DIR and well formed, not that they are the current version of the pack.
Standard library only; Python 3.8 or later.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import subprocess  # nosec B404: runs git, and the repository's own scripts/dox_lint.py or the pack's DOX lint, with argument lists
import sys
from pathlib import Path

# Without `.ham/records` the records sit below the hidden folder .ham; the value `docs` or another folder takes its place.
DEFAULT_BASE = ".ham"
# The records folder of the runs made before the rename. It is the base of a run only when it alone holds records (choose_base); support ends with release 6.00.
EARLIER_BASE = ".cah"  # COMPAT-CAH-DATA
STATE_FILES, STATE_DIRS = ("records", "test-command"), ("lifecycle", "research", "context")
RECORDS = DEFAULT_BASE + "/lifecycle"
GOAL, LOG, RED_DIR = RECORDS + "/GOAL.md", RECORDS + "/LOG.md", RECORDS + "/red"
RESEARCH_DIR, CONTEXT_INDEX = DEFAULT_BASE + "/research", DEFAULT_BASE + "/context/INDEX.md"
LOCATOR_NAME, LOCATOR_MAX, FOLDER_BYTES_MAX = "records", 4096, 100
ITEM_MAX, FOLDER_MAX = 256 * 1024, 2 * 1024 * 1024
GOAL_LABELS = ["SPECIFIC", "MEASURABLE", "ACHIEVABLE", "TIME-BOUND", "VERIFY"]
CODE_EXT = {".py", ".rs", ".go", ".java", ".kt", ".scala", ".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".rb", ".php", ".c", ".cc",
            ".cpp", ".h", ".hpp", ".cs", ".swift", ".sh", ".sql", ".lua", ".dart", ".ex", ".exs", ".clj"}
TEST_DIRS = {"tests", "test", "__tests__", "spec", "specs", "e2e", "fixtures", "testdata"}
TEST_SUFFIX = ("_test.py", "_test.go", "_test.rs", "_test.js", "_test.ts", "_spec.rb", "_spec.js", "_spec.ts")
SCRIPT_EXT, SCRIPT_TEST_PREFIX = (".sh", ".bash", ".py"), ("test-", "check-", "check_", "verify-", "verify_")
# The script that runs the tests of the project is named for it (`scripts/test.sh`, `run-tests.py`): its name without the extension is one of these.
SCRIPT_TEST_STEMS = ("test", "tests", "check", "verify", "run-tests", "run_tests")
SKIP = re.compile(r"@pytest\.mark\.(?:skip|xfail)|pytest\.(?:skip|xfail)\(|unittest\.skip|@skip\b|\bxfail\b|\.only\(|\bxit\(|\bxdescribe\(|"
                  r"\b(?:it|test|describe)\.skip\b|@Ignore\b|@Disabled\b|\bt\.Skip(?:Now)?\(|#\[ignore\]|\bskipTest\(")
SHELL_EXT, QUOTED = (".sh", ".bash", ".zsh", ".ksh", ".fish"), re.compile(r"([\"'`])(?:\\.|(?!\1)[^\\])*\1")
NOT_RUN_CALL = re.compile(r"""(?:\bskipTest|pytest\.skip|\bt\.Skip)\(\s*(?:(?:reason|msg)\s*=\s*)?[A-Za-z]*["'`]NOT RUN:""")  # the call's message, maybe as reason= or msg=; t.SkipNow( has none
TOOL_LOOKUP = re.compile(r"\bwhich\(|\bcommand -v\b|\b(?:exec|os)\.LookPath\(")
TOOL_MISSING = re.compile(r"""\bis\s+None\b|==\s*None\b|\bnot\s+(?:shutil\.)?which\(|!=\s*nil\b|==\s*(?:""|'')|!=\s*0\b""")
ASSERTION = re.compile(r"\bassert\w*|\bexpect\s*\(")
SECRETS = [
    ("aws-access-key", re.compile(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b")),
    ("private-key", re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")),
    ("github-token", re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b")),
    ("slack-token", re.compile(r"\bxox[abprs]-[A-Za-z0-9-]{10,}\b")),
    ("bearer-token", re.compile(r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{24,}")),
    ("signed-url", re.compile(r"(?i)[?&](?:X-Amz-Signature|X-Amz-Credential|sig|token)=[A-Za-z0-9%/+=_-]{16,}")),
    ("url-with-password", re.compile(r"\b[a-z][a-z0-9+.-]*://[^\s:/@]+:(?P<pw>[^\s@/]+)@")),
]
# A connection URL in a README may show where the password goes: <pw>, ${PASSWORD}, $PASSWORD, {password}, {{password}}, %(password)s, %s or ****.
# That names a place and holds no password. Any other text in that place is a finding.
PLACEHOLDER = re.compile(r"^(?:<[^<>\s]+>|\$\{[A-Za-z_][A-Za-z0-9_]*\}|\$[A-Za-z_][A-Za-z0-9_]*|\{\{[^{}\s]*\}\}|\{[A-Za-z_][A-Za-z0-9_]*\}|%\([A-Za-z_][A-Za-z0-9_]*\)s|%s|\*+)$")
COUNT = r"(?:\d+|unknown)"  # a tool that prints no count is logged as unknown, never as an invented number
# The note is the runner's last line as it came: indented, empty, or straight after the bar.
RUN = re.compile(r"^RUN \| (?P<cmd>\S.*?) \| exit (?P<code>-?\d+) \| pass (?P<passed>%s) fail (?P<failed>%s) \|(?P<note>.*)$" % (COUNT, COUNT))
NOT_RUN = re.compile(r"^NOT RUN \| (?P<what>\S.*?) \| (?P<why>\S.*)$")
DATE = re.compile(r"\d{4}-\d{2}-\d{2}")
EVIDENCE = re.compile(r"(?i)\b(?:tests?|pass(?:ed|es|ing)?|exit|checks?)\b")
# A goal card that says to write no AGENTS.md: a refusal and a verb ("do not write"), a verb or a report of the request and "no" ("asked for no"), "without", or a
# "no" that begins a sentence, clause, quotation or list item; only "a", "an", "any", "the" and "root" may stand before the file name. "DOX off", "no docs" and "has no
# AGENTS.md yet" are none. The words are no repeated group holding a run of whitespace: the pinned semgrep rule regex_dos flags that shape.
NO_AGENTS_MD = re.compile(r"(?mi)(?:\b(?:do not|don't|never)\s+(?:write|create|add|make|generate|include)"
                          r"|\b(?:write|create|add|make|generate|include|requested|asked for|wants?)\s+no"
                          r"|\bwithout"
                          r"|(?:^|[.;:!?\n(\"'`*-])\s*no)"
                          r"\s(?:\s|\b(?:a|an|any|the|root)\b)*agents\.md\b")
CONTRACT_TITLE = "# Development lifecycle"
# A goal check that limits the changed paths (issue 1442): one backtick span (SPAN) in which git comes before diff and diff before --name-only or
# --name-status (PATH_LIMIT). The span holds no newline, so `.*` stays inside it.
SPAN = re.compile(r"`[^`\n]+`")
PATH_LIMIT = re.compile(r"\bgit\b.*\bdiff\b.*--name-(?:only|status)\b")
README_NOTE = "note: README.md left as it is, outside the goal card's path limit: "
# A fence line of a fenced code block (issue 1447): three or more backticks or tildes after spaces or tabs, then the rest of the line (an info string
# when it opens a fence). The run of one character is taken whole, so the rest never starts with that character.
FENCE = re.compile(r"^[ \t]*(`{3,}|~{3,})(.*)$")
STEP_NAMES = ["Goal card", "Research", "Context", "Test first", "Build and test", "Loop", "Deliver", "Self-check"]
SKILL_NAMES = ["research", "context", "tdd", "build-test", "loop", "delivery", "check"]
SKILL_DIR, SCRIPT_REL = ".agents/skills", ".agents/skills/lifecycle-check/scripts/lifecycle_check.py"
DOX_LINT_NAME = "scripts/dox_lint.py"  # issue 578: the docs gate the hard DOX starter names
SKILL_LINES_MAX, DESCRIPTION_MAX = 60, 1024


def locator_folder(value: str) -> tuple:
    """(folder, "") for a locator value that names a plain folder of the repository, else ("", why not). The harness reader's grammar: letters, digits, `.`, `_`, `-`, `/`; no part
    empty, `.`, `..`, `.git` or starting with `-`; at most 100 bytes; trailing slashes dropped."""
    folder = value.rstrip("/")
    if not folder:
        return "", "the folder is empty"
    if len(folder) > FOLDER_BYTES_MAX:
        return "", "the folder is longer than %d bytes" % FOLDER_BYTES_MAX
    if folder.startswith("/"):
        return "", "the folder must be relative to the repository, not absolute"
    if not re.fullmatch(r"[A-Za-z0-9._/-]+", folder):
        return "", "the folder may hold letters, digits, '.', '_', '-' and '/' only"
    for part in folder.split("/"):
        if not part:
            return "", "the folder has an empty part"
        if part in (".", ".."):
            return "", "the folder must not hold '.' or '..' as a part"
        if part.startswith("-"):
            return "", "no part of the folder may start with '-'"
        if part.lower() == ".git":
            return "", "the folder must not be inside .git"
    return folder, ""


def parse_locator(text: str) -> tuple:
    """(kind, value) of the text of `.ham/records`: ("default", "") with no value line, ("off", ""), ("moved", folder) or ("invalid", why). Blank lines and lines that start with `#`
    are skipped, the first other line is the value, and only spaces, tabs and carriage returns are trimmed from a line (the same lines as the reader in agentd)."""
    for line in text.split("\n"):
        value = line.strip(" \t\r")
        if not value or value.startswith("#"):
            continue
        if value.isascii() and value.lower() == "off":
            return "off", ""
        folder, why = locator_folder(value)
        return ("moved", folder) if folder else ("invalid", why)
    return "default", ""


class RecordsFolderError(Exception):
    """The folder of the records cannot be chosen: both folders hold records."""


def holds_state(folder: Path) -> bool:
    """Whether `folder`, a real directory, holds a regular file of STATE_FILES or one at any depth below a folder of STATE_DIRS; links count as nothing."""
    if folder.is_symlink() or not folder.is_dir():
        return False
    for name in STATE_FILES:
        entry = folder / name
        if entry.is_file() and not entry.is_symlink():
            return True
    for name in STATE_DIRS:
        top = folder / name
        if top.is_symlink() or not top.is_dir():
            continue
        for _dirpath, _dirs, files in os.walk(str(top), followlinks=False):
            if any((Path(_dirpath) / f).is_file() and not (Path(_dirpath) / f).is_symlink() for f in files):
                return True
    return False


def choose_base(root: Path) -> str:
    """The records folder, chosen once: the one of `.ham` and the earlier folder that holds state; `.ham` if neither; both: RecordsFolderError."""
    current, earlier = holds_state(root / DEFAULT_BASE), holds_state(root / EARLIER_BASE)
    if current and earlier:
        raise RecordsFolderError("records: both %s and %s hold records; keep the records of this run in one of them" % (DEFAULT_BASE, EARLIER_BASE))
    return EARLIER_BASE if earlier and not current else DEFAULT_BASE


def read_locator(root: Path, base: str = DEFAULT_BASE) -> tuple:
    """(kind, value) of `<base>/records`, read without following a link; a missing file or a link is the default."""
    folder, path = root / base, root / base / LOCATOR_NAME
    if folder.is_symlink() or not folder.is_dir() or path.is_symlink() or not path.is_file():
        return "default", ""
    try:
        data = path.read_bytes()
    except OSError:
        return "default", ""
    if len(data) > LOCATOR_MAX:
        return "invalid", "the file is longer than %d bytes" % LOCATOR_MAX
    try:
        return parse_locator(data.decode("utf-8"))
    except UnicodeDecodeError:
        return "invalid", "the file is not UTF-8 text"


class Layout:
    """Where the records are: in the base folder (.ham/), in the folder that `<base>/records` puts in its place, or nowhere (`off`)."""

    def __init__(self, kind: str = "default", folder: str = "", base: str = DEFAULT_BASE) -> None:
        self.kind, self.folder, self.base = kind, folder, base
        self.locator = base + "/" + LOCATOR_NAME
        where = folder if kind == "moved" else base
        self.records = where + "/lifecycle"
        self.goal, self.log, self.red_dir = self.records + "/GOAL.md", self.records + "/LOG.md", self.records + "/red"
        self.research_dir = where + "/research"
        self.context_dir = where + "/context"
        self.context_index = self.context_dir + "/INDEX.md"

    @property
    def off(self) -> bool:
        return self.kind == "off"

    def line(self) -> str:
        """The first line the script prints when the layout is not the default."""
        if self.off:
            return "LAYOUT records off (from %s)" % self.locator
        if self.kind == "moved":
            return "LAYOUT records in %s (from %s)" % (self.folder, self.locator)
        return "LAYOUT records in %s (the folder of earlier runs; %s holds none)" % (self.base, DEFAULT_BASE)


LAYOUT = Layout()


def records_off() -> tuple:
    return "NA", "records off (%s says off)" % LAYOUT.locator


class Context:
    """What the checks look at: the repository, all commits, where the run starts, the run's commits and the paths they touched."""

    def __init__(self, root: Path, commits: list, start: int) -> None:
        self.root, self.commits, self.start = root, commits, start
        self.run = commits[start:]
        self.touched = {p for c in self.run for p in c.paths()}


class Commit:
    def __init__(self, sha: str, subject: str) -> None:
        self.sha, self.subject, self.files = sha, subject, []

    def paths(self) -> list:
        return [p for _, p in self.files]


def git(root: Path, *args: str) -> tuple:
    done = subprocess.run(["git", "-C", str(root), "-c", "core.quotepath=false", *args], capture_output=True, text=True,  # nosec B603: argument list, no shell, program is git; B607: bare name git looked up on PATH
                          encoding="utf-8", errors="replace")
    return done.returncode, done.stdout


def is_test(path: str) -> bool:
    parts = path.split("/")
    name = parts[-1]
    low = name.lower()
    # A file named AGENTS.md is a document about its folder, also in tests/ (a DOX project has one there): its words xfail and assert are prose, never a test.
    if low == "agents.md":
        return False
    # A script that checks the work's contract (`check-contract.sh`, `test-unit.sh`) is a test, as is one that runs the tests (`scripts/test.sh`).
    script_test = low.endswith(SCRIPT_EXT) and (low.startswith(SCRIPT_TEST_PREFIX) or low.rsplit(".", 1)[0] in SCRIPT_TEST_STEMS)
    return (any(p.lower() in TEST_DIRS for p in parts[:-1]) or low.startswith("test_") or low.endswith(TEST_SUFFIX) or ".test." in low
            or ".spec." in low or low == "conftest.py" or script_test or re.search(r"(?:Tests?|IT)\.(?:java|kt|scala)$", name) is not None)


def fixture_data(path: str) -> bool:
    """A file below a fixtures or testdata folder that is no test by its own name (a copied earlier script, a sample): its skip words are data."""
    parts = path.split("/")
    return any(p.lower() in ("fixtures", "testdata") for p in parts[:-1]) and not is_test(parts[-1])


def is_doc(path: str) -> bool:
    return (path.startswith("docs/") or path.startswith((LAYOUT.records + "/", LAYOUT.research_dir + "/", LAYOUT.context_dir + "/"))
            or Path(path).suffix.lower() in {".md", ".txt", ".rst"})


def is_code(path: str) -> bool:
    return not is_doc(path) and not is_test(path) and Path(path).suffix.lower() in CODE_EXT


def history(root: Path) -> list:
    """The commits, oldest first, each with its (status, path) list."""
    code, out = git(root, "log", "--topo-order", "--reverse", "--name-status", "--no-renames", "--format=@@@%H%x09%s")
    commits = []
    if code != 0:
        return commits
    for line in out.split("\n"):
        if line.startswith("@@@"):
            sha, _, subject = line[3:].partition("\t")
            commits.append(Commit(sha, subject))
        elif line.strip() and commits:
            status, _, path = line.partition("\t")
            commits[-1].files.append((status[:1], path))
    return commits


def start_index(root: Path, commits: list, base: str) -> int:
    """Where the run begins: after the commits reachable from `base`, or 0 (the whole history) when no base is named."""
    if not base:
        return 0
    code, out = git(root, "rev-list", base)
    reachable = set(out.split())
    return next((i for i, c in enumerate(commits) if c.sha not in reachable), len(commits))


def first_parent(root: Path, base: str):
    """The full ids of the run's own commits: `git rev-list --first-parent HEAD ^<base>`, or the whole first-parent chain with no base; None when
    git fails. A commit a merge brought in from another line is not one of them."""
    code, out = git(root, "rev-list", "--first-parent", "HEAD", *(["^" + base] if base else []))
    return set(out.split()) if code == 0 else None


def own_commits(commits: list) -> list:
    """The commits of the slice that are the run's own (OWN), in slice order; the slice unchanged when the walk failed (OWN is None)."""
    return list(commits) if OWN is None else [c for c in commits if c.sha in OWN]


def named_base(root: Path, option: str) -> tuple:
    """(base commit or "", error text): the --base option, else the `Base commit: <hash>` of the goal card. A base must be a commit here."""
    where = "--base"
    base = option
    if not base:
        m = re.search(r"(?mi)\bbase commit:\s*`?([0-9a-f]{7,40})\b", read(root, LAYOUT.goal))
        base, where = (m.group(1), LAYOUT.goal) if m else ("", "")
    if base and git(root, "rev-parse", "--verify", "--quiet", base + "^{commit}")[0] != 0:
        return "", "%s names %s, which is not a commit of %s" % (where, base, root)
    return base, ""


def reflog_base(root: Path) -> str:
    """The parent of the oldest commit entry in the reflog of HEAD (the entries the scanner kit reads); "-" for the root commit; "" for none."""
    made = [ln.split()[0] for ln in git(root, "log", "-g", "--format=%H %gs", "HEAD", "--")[1].split("\n") if re.match(r"\w+ (commit|merge |cherry-pick|revert)", ln)]
    code, out = git(root, "rev-parse", "-q", "--verify", made[-1] + "^") if made else (1, "")
    if code:
        return "-" if made else ""
    return out.strip() if git(root, "merge-base", "--is-ancestor", out.strip(), "HEAD")[0] == 0 else ""


def read(root: Path, rel: str) -> str:
    try:
        return (root / rel).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""


def unfenced(text: str) -> str:
    """The text with every line of a fenced code block left empty (issue 1447), so a heading inside a fence is no heading. As CommonMark opens and
    closes a fence: a line of three or more backticks or tildes opens one (a backtick fence's info string holds no backtick); a line of the same
    character, at least as many, and nothing after them but spaces or tabs closes it; an unclosed fence runs to the end. A fence line may be indented
    by any spaces and tabs: a list item's fence sits at the item's content column, and the check reads no list."""
    out, fence = [], ""
    for line in text.split("\n"):
        found = FENCE.match(line)
        if fence:
            if found and found.group(1)[0] == fence[0] and len(found.group(1)) >= len(fence) and not found.group(2).strip(" \t"):
                fence = ""
            out.append("")
        elif found and not (found.group(1)[0] == "`" and "`" in found.group(2)):
            fence = found.group(1)
            out.append("")
        else:
            out.append(line)
    return "\n".join(out)


def last_touch(commits: list, rel: str) -> int:
    hits = [i for i, c in enumerate(commits) if rel in c.paths()]
    return hits[-1] if hits else -1


def first_code(commits: list) -> int:
    for i, c in enumerate(commits):
        if any(is_code(p) for p in c.paths()):
            return i
    return -1


ORDER_CHARS = 320  # LC-8 folds the order problem and one cleanup trap with its count


def short(text: str, limit: int = 240) -> str:
    text = " ".join(text.split())
    return text if len(text) <= limit else text[: limit - 3] + "..."


def verdict(problems: list, ok: str, limit: int = 240) -> tuple:
    return ("FAIL", short("; ".join(problems), limit)) if problems else ("PASS", ok)


# ---------------------------------------------------------------- the checks
def check_research(root: Path, commits: list, start: int = 0) -> tuple:
    if LAYOUT.off:
        return records_off()
    research = LAYOUT.research_dir
    touched = {p for c in commits for p in c.paths()}
    notes = [n for n in (sorted((root / research).glob("*.md")) if (root / research).is_dir() else [])
             if research + "/" + n.name in touched]
    if not notes:
        return "FAIL", "no note written in %s/ by this run (write one per unfamiliar library, API or rule, or per design choice)" % research
    problems = []
    for note in notes:
        text = note.read_text(encoding="utf-8", errors="replace")
        headings = unfenced(text)  # issue 1447: a heading inside a fenced code block is no heading
        missing = [w for w in ("Question", "Sources", "Findings", "Decision")
                   if not re.search(r"(?mi)^\s*(?:#+\s*|\*\*|[-*]\s*)?%s\b" % w, headings)]
        if missing:
            problems.append("%s lacks %s" % (note.name, ", ".join(missing)))
        elif not re.search(r"(?i)\b(?:verified|source-reported|inferred|unknown)\b", text):
            problems.append("%s labels no finding (verified, source-reported, inferred or unknown)" % note.name)
    return verdict(problems, "%d note(s), each with question, sources, labelled findings and a decision" % len(notes))


def table_rows(text: str) -> tuple:
    header, rows = None, []
    for n, line in enumerate(text.split("\n")):
        if not line.strip().startswith("|"):
            continue
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        if all(re.fullmatch(r":?-{3,}:?", c) for c in cells if c) and any(cells):
            if rows and rows[-1][0] == n:  # a header: the line above a rule line
                rows[-1][2] = True
            continue
        if header is None:
            header = [c.lower() for c in cells]
        elif [c.lower() for c in cells] != header:
            rows.append([n + 1, cells, False, line.strip()])
    return header, rows


def column(header: list, *names: str) -> int:
    for i, h in enumerate(header or []):
        if any(n in h for n in names):
            return i
    return -1


def check_context(root: Path, commits: list, start: int = 0) -> tuple:
    if LAYOUT.off:
        return records_off()
    index = LAYOUT.context_index
    text = read(root, index)
    if not text:
        return "FAIL", "%s not found (list what you keep reading, or write `None: <reason>`)" % index
    header, rows = table_rows(text)
    if not rows:
        if re.search(r"(?m)^\s*None:\s*\S", text):
            return "PASS", "no outside context, reason given"
        return "FAIL", "%s has no table row and no `None: <reason>` line" % index
    cols = {k: column(header, *v) for k, v in {"origin": ("origin",), "date": ("date",), "sha": ("sha",), "licence": ("licen",)}.items()}
    absent = [k for k, i in cols.items() if i < 0]
    if absent:
        return "FAIL", "the table has no column for %s" % ", ".join(absent)
    own = None
    if start and git(root, "ls-files", index)[1]:  # with a base, a row the run did not add is a note
        own, sha, run = set(), "-", {c.sha for c in commits} | {"-"}
        for args in (("log", "-p", "--format=@@@%H"), ("diff", "HEAD")):
            proc = subprocess.Popen(["git", "-C", str(root), *args, "-U0", "--no-color", "--no-ext-diff", "--", index], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)  # nosec B603: argument list, no shell; B607: git on PATH
            for t in (raw.decode("utf-8", "replace") for raw in proc.stdout):
                sha = t[3:].strip() if t[:3] == "@@@" else sha
                if t[:1] == "+" and t[:3] != "+++" and sha in run:
                    own.add(t[1:].strip())
            proc.wait()
            sha = "-"
    problems, notes, bad = [], [], 0
    for number, cells, head, line in rows:
        found = []
        cells = cells + [""] * (len(header) - len(cells))
        origin = cells[cols["origin"]].strip("` ")
        label = origin or "(empty origin)"
        if not origin:
            found.append("a row has no origin")
        if not DATE.search(cells[cols["date"]]):
            found.append("%s: no date (YYYY-MM-DD)" % label)
        if not cells[cols["licence"]].strip():
            found.append("%s: no licence" % label)
        digest = cells[cols["sha"]].strip("` ").lower()
        if digest != "unsaved" and not re.fullmatch(r"[0-9a-f]{64}", digest):
            found.append("%s: sha256 is neither 64 hex characters nor `unsaved`" % label)
        local = root / origin if origin and "://" not in origin and not origin.startswith("/") and ".." not in origin else None
        if local is not None and local.is_file():
            data = local.read_bytes()
            if len(data) > ITEM_MAX:
                found.append("%s: %d bytes, over the %d-byte item cap" % (label, len(data), ITEM_MAX))
            if re.fullmatch(r"[0-9a-f]{64}", digest) and hashlib.sha256(data).hexdigest() != digest:
                found.append("%s: sha256 does not match the file" % label)
        if head:
            found = ["line %d: a table header that differs from the first header" % number]
        if own is None or line in own:
            problems += found
        elif found:
            bad += 1
            notes += found if head else ["line %d: %s" % (number, f) for f in found]
    folder = sum(p.stat().st_size for p in (root / LAYOUT.context_dir).rglob("*") if p.is_file())
    if folder > FOLDER_MAX:
        problems.append("%s holds %d bytes, over the %d-byte folder cap" % (LAYOUT.context_dir, folder, FOLDER_MAX))
    ok = "%d item(s), each with origin, date, sha256 and licence; hashes recompute" % sum(not r[2] for r in rows)
    if notes:
        note = "note: %d inherited row(s) left as they are: %s" % (bad, "; ".join(notes))
        ok, problems = short(ok + "; " + note), problems + [note] * bool(problems)
    return verdict(problems, ok)


def red_record(path: Path) -> list:
    fields = {}
    for line in path.read_text(encoding="utf-8", errors="replace").split("\n"):
        m = re.match(r"^\s*([A-Za-z]+)\s*:\s*(.*)$", line)
        if m:
            fields.setdefault(m.group(1).lower(), m.group(2).strip())
    problems = []
    if not fields.get("command"):
        problems.append("%s has no `command:` line" % path.name)
    if not re.fullmatch(r"-?\d+", fields.get("exit", "")):
        problems.append("%s has no integer `exit:` line" % path.name)
    elif int(fields["exit"]) == 0:
        problems.append("%s: exit 0 is not a red run" % path.name)
    if not fields.get("failure"):
        problems.append("%s has no `failure:` line (the failing assertion or the missing name)" % path.name)
    return problems


def check_red_first(root: Path, commits: list, start: int = 0) -> tuple:
    if LAYOUT.off:
        return records_off()
    own = own_commits(commits)  # the order of code and tests: the run's own first-parent commits; the red records: every commit
    code_at = first_code(own)
    if code_at < 0:
        return "NA", "no code in the history"
    problems = []
    touched = {p for c in commits for p in c.paths()}
    red_dir = LAYOUT.red_dir
    records = [r for r in (sorted((root / red_dir).glob("*.txt")) if (root / red_dir).is_dir() else [])
               if red_dir + "/" + r.name in touched]
    if not records:
        problems.append("no red record in %s/" % red_dir)
    for rec in records:
        problems += red_record(rec)
    tests_only = [i for i, c in enumerate(own) if any(is_test(p) for p in c.paths()) and not any(is_code(p) for p in c.paths())]
    mixed = sum(1 for c in own if any(is_test(p) for p in c.paths()) and any(is_code(p) for p in c.paths()))
    if not tests_only:
        problems.append("no commit holds tests without code")
    elif tests_only[0] > code_at:
        problems.append("code was committed (%s) before the first test-only commit (%s)" % (own[code_at].sha[:7], own[tests_only[0]].sha[:7]))
    return verdict(problems, "%d red record(s); test-only commit %s before first code commit %s; %d mixed commit(s)" % (
        len(records), own[tests_only[0]].sha[:7] if tests_only else "-", own[code_at].sha[:7], mixed))


def reports_not_run(line: str, before) -> bool:
    """An added skip line of NOT RUN calls only, right after the added line `before` (or None), which finds the tool missing."""
    return bool(NOT_RUN_CALL.search(line) and not SKIP.search(NOT_RUN_CALL.sub(" ", line)) and before
                and TOOL_LOOKUP.search(before) and TOOL_MISSING.search(before))


def test_changes(root: Path, start: int = 0, facts: dict = None) -> tuple:
    """(deleted test files, skip markers added, assertion count after each commit, test lines seen) over the history, from `git log -p`.
    Deletions and skips count from commit `start` on, assertions over all. It fills `facts`: "not_run", skip calls that say NOT RUN (no skip),
    and "own", after each commit the assertions the run removed that it had added to the same file. A deleted file that `fixture_data` names is no
    deleted test, and each test file added from commit `start` on (also by a test-fix: commit) that no later commit deletes cancels one deleted test
    of the same file name, the earliest first: a move is a deletion and an addition here."""
    proc = subprocess.Popen(["git", "-C", str(root), "-c", "core.quotepath=false", "log", "--topo-order", "--reverse", "-p", "-U0", "--no-color",  # nosec B603: argument list, no shell; B607: git on PATH
                             "--no-ext-diff", "--no-renames", "--format=@@@%H%x09%s"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    deleted, skipped, totals, not_run, own = [], [], [], [], []
    running, path, exempt, sha, seen_test, index, tested, before, prev = 0, None, False, "", False, -1, False, None, None
    added, gone, mine = {}, [], {}  # assertion lines: added and removed by this commit, added by the run before
    born = {}  # the test files the run added that are still there, one entry per path

    def settle() -> None:
        totals.append(running)
        mine_gone = 0
        for text in gone:
            if added.get(text, 0) > 0:  # moved
                added[text] -= 1
            elif mine.get(text, 0) > 0:
                mine[text] -= 1
                mine_gone += 1
        own.append((own[-1] if own else 0) + max(0, mine_gone - sum(added.values())))
        for text, n in added.items():
            mine[text] = mine.get(text, 0) + n
        added.clear(), gone.clear()
    for line in (t for raw in proc.stdout for t in raw.decode("utf-8", "replace").replace("\r\n", "\n").replace("\r", "\n").split("\n")):
        if line:  # the added line before this one, in its hunk
            prev, before = before, line if line.startswith("+") and not line.startswith("+++") else None
        if line.startswith("@@@"):
            if sha:
                settle()
            sha, _, subject = line[3:].partition("\t")
            exempt, path, index, tested = subject.startswith("test-fix:"), None, index + 1, False
        elif line.startswith("diff --git "):
            path = line.rsplit(" b/", 1)[-1]
            tested, low = is_test(path), path.lower()
        elif line.startswith("deleted file mode") and tested:
            born.pop(path, None)
            if not exempt and index >= start and not fixture_data(path):
                deleted.append((path, "%s (%s)" % (path, sha[:7])))
        elif line.startswith("new file mode") and tested and index >= start and not fixture_data(path):
            born[path] = None
        elif tested and not exempt and line and line[0] in "+-" and not line.startswith(("+++", "---")):
            seen_test = seen_test or index >= start
            if line[0] == "+" and index >= start and not low.endswith(SHELL_EXT) and not fixture_data(path) and SKIP.search(QUOTED.sub("''", line) if low.endswith(tuple(CODE_EXT)) else line):
                (not_run if reports_not_run(line, prev) else skipped).append("%s (%s)" % (path, sha[:7]))
            if ASSERTION.search(line):
                running += 1 if line[0] == "+" else -1
                if index >= start:
                    text = hashlib.sha256((path + "\n" + line[1:].strip()).encode()).digest()
                    if line[0] == "+":
                        added[text] = added.get(text, 0) + 1
                    else:
                        gone.append(text)
    proc.stdout.close()
    if proc.wait() != 0:
        return [], [], [], False
    if sha:
        settle()
    names = {}  # file name -> how many deletions of that name the run's additions still cancel
    for kept in born:
        name = kept.rsplit("/", 1)[-1]
        names[name] = names.get(name, 0) + 1
    gone_tests = []
    for gone_path, label in deleted:
        name = gone_path.rsplit("/", 1)[-1]
        if names.get(name, 0) > 0:
            names[name] -= 1
        else:
            gone_tests.append(label)
    if facts is not None:
        facts.update(not_run=not_run, own=own)
    return gone_tests, skipped, totals, seen_test


def check_tests_kept(root: Path, commits: list, start: int = 0) -> tuple:
    facts = {"not_run": [], "own": []}
    deleted, skipped, totals, seen = test_changes(root, start, facts)
    if not seen and not deleted:
        return "NA", "no test file in the history"
    problems = []
    if deleted:
        problems.append("test file deleted: %s" % ", ".join(deleted[:3]))
    if skipped:
        problems.append("skip or xfail added: %s" % ", ".join(skipped[:3]))
    window = totals[max(start - 1, 0):]  # the level the project had when the run began, then each commit of the run
    # With a base the run may remove its own assertions (put back, the count must not fall), never below the base level.
    kept = [t + o for t, o in zip(window, facts["own"][start - 1:])] if start else window
    level = ""
    if start and window and window[-1] < window[0]:
        problems.append("assertions fell from %d at the base to %d" % (window[0], window[-1]))
    elif window and window[-1] < max(window):
        if kept[-1] < max(kept):
            problems.append("assertions fell from %d to %d" % (max(window), window[-1]))
        level = " (%d at the base, peak %d)" % (window[0], max(window))
    ok = "%d assertion(s) now%s; no test file deleted; no skip added" % (totals[-1] if totals else 0, level)
    if facts["not_run"]:
        ok += "; %d skip call(s) report NOT RUN: %s" % (len(facts["not_run"]), ", ".join(facts["not_run"][:3]))
    return verdict(problems, ok)


def parse_log(text: str) -> tuple:
    runs, not_runs, blocked, problems = [], 0, None, []
    for number, line in enumerate(text.split("\n"), start=1):
        if line.startswith("RUN"):
            m = RUN.match(line)
            if m:
                runs.append(m)
            else:
                problems.append("line %d is not `RUN | <command> | exit <n> | pass <n or unknown> fail <n or unknown> | <note>`" % number)
        elif line.startswith("NOT RUN"):
            if NOT_RUN.match(line):
                not_runs += 1
            else:
                problems.append("line %d is not `NOT RUN | <what> | <reason>`" % number)
        elif line.startswith("BLOCKED:"):
            blocked = line[len("BLOCKED:"):].strip()
    return runs, not_runs, blocked, problems


# The scripts of this skill. A RUN row whose every step runs one of them checks the records or scans files, and is no test run.
CHECK_SCRIPTS = ("lifecycle_check.py", "scanner_kit.py")


def runs_a_check_script(step: str) -> bool:
    """Whether a word of the step, without its quotes, is the file name of a script of CHECK_SCRIPTS or a path that ends with it."""
    return any(w.strip("'\"").rsplit("/", 1)[-1] in CHECK_SCRIPTS for w in re.split(r"[ \t]", step) if w)


# The nouns after `base` that name a copy of the tree, as in `base worktree` and `base-commit checkout`.
BASE_NOUNS = ("commit", "worktree", "worktrees", "checkout", "tree", "copy")


def names_base_part(words: list) -> bool:
    """Whether the words of one part of a note place the run at the base commit: `at`, `in` or `on`, the words the, a, clean, fresh or git,
    `base` in any letter case, then nothing, a noun of BASE_NOUNS or a commit id (7 to 40 hexadecimal digits); or `base` and such a noun; or
    the capital word BASE alone."""
    placed = bool(words) and words[0].lower() in ("at", "in", "on")
    rest = words[1:] if placed else words
    while rest and rest[0].lower() in ("the", "a", "clean", "fresh", "git"):
        rest = rest[1:]
    if not rest or rest[0].lower() != "base":
        return False
    if len(rest) == 1:
        return placed or rest[0] == "BASE"
    after = rest[1]
    return after.lower() in BASE_NOUNS or (placed and 7 <= len(after) <= 40 and all(c in "0123456789abcdefABCDEF" for c in after))


def names_base(note: str) -> bool:
    """Whether a note (its parts cut at ( ) ; , : and #, its words of letters, digits and _) places the run at the base commit; a note that
    also names the head sets two runs side by side and belongs to a run of the head."""
    if any(w.lower() == "head" for w in re.split(r"[^A-Za-z0-9_]+", note)):
        return False
    return any(names_base_part([w for w in re.split(r"[^A-Za-z0-9_]+", part) if w]) for part in re.split(r"[();,:#]", note))


def at_base(command: str) -> bool:
    """Whether a note in parentheses at the end of the command column, as the contract's (at BASE), places the run at the base commit, outside
    this checkout. The groups are read from the end, each after a space or tab and holding no parenthesis."""
    text = command.rstrip(" \t")
    while text.endswith(")"):
        start = text.rfind("(")
        if start <= 0 or text[start - 1] not in " \t" or ")" in text[start + 1:-1]:
            return False
        if names_base(text[start + 1:-1]):
            return True
        text = text[:start].rstrip(" \t")
    return False


def is_test_run(command: str) -> bool:
    """Whether a RUN row with this command is a test run of this checkout: not when its note places it at the base commit (at_base), and not
    when every step (the command split at ;, && and ||, a cd, export or source step not counted) runs this script or the scanner kit. The harness has
    twins of this rule."""
    steps = [s.strip(" \t") for s in command.replace("&&", ";").replace("||", ";").split(";")]
    steps = [s for s in steps if s and not s.startswith(("cd ", "export ", "source "))]
    return not at_base(command) and (not steps or not all(runs_a_check_script(s) for s in steps))


def last_test_run(runs: list):
    """The last RUN row that is a test run, or None."""
    for m in reversed(runs):
        if is_test_run(m.group("cmd")):
            return m
    return None


def dirty_code(root: Path) -> list:
    code, out = git(root, "status", "--porcelain")
    paths = [line[3:] for line in out.split("\n") if len(line) > 3]
    return [p for p in paths if is_code(p) or is_test(p)] if code == 0 else []


def note_says_pass(note: str) -> bool:
    """Whether the note of a RUN row says PASS for itself: the upper-case word PASS (a word is a run of ASCII letters and digits), not right after not, no, never or the t of n't (any
    case), and none of the upper-case words FAIL, FAILS, FAILED, FAILING. A wrapper that compares a failing suite with the failures the base commit already has writes `NEW-FAILURES PASS`;
    such a row is not a red run. The harness has twins of this rule."""
    words = [w for w in re.split(r"[^A-Za-z0-9]+", note) if w]
    if any(w in ("FAIL", "FAILS", "FAILED", "FAILING") for w in words):
        return False
    return any(w == "PASS" and not (i > 0 and words[i - 1].lower() in ("not", "no", "never", "t")) for i, w in enumerate(words))


def check_build_test(root: Path, commits: list, start: int = 0) -> tuple:
    if LAYOUT.off:
        return records_off()
    log = LAYOUT.log
    text = read(root, log)
    if not text:
        return "FAIL", "%s not found (one `RUN | ...` line per run, `NOT RUN | ...` for what you did not run)" % log
    runs, not_runs, blocked, problems = parse_log(text)
    if not runs and not not_runs:
        problems.append("no RUN or NOT RUN entry")
    if problems:
        return "FAIL", short("; ".join(problems))
    code_at = first_code(commits)
    if code_at < 0:
        return "PASS", "%d NOT RUN entr(ies), no code in the history" % not_runs
    if blocked is not None:
        return "NA", "the run ended BLOCKED; the last recorded run is not required to be green"
    last_code = max(i for i, c in enumerate(commits) if any(is_code(p) for p in c.paths()))
    if not runs:
        problems.append("no RUN entry although the history holds code")
    else:
        final = last_test_run(runs)
        if final is None:
            problems.append("no test run in the log besides the self-check, the scanner kit and runs at BASE")
        else:
            failed = final.group("failed")
            if int(final.group("code")) != 0 or (failed != "unknown" and int(failed) != 0 and not note_says_pass(final.group("note"))):
                problems.append("the last run is red (exit %s, fail %s)" % (final.group("code"), final.group("failed")))
    if last_touch(commits, log) < last_code:
        problems.append("%s was last committed before the last code commit (%s); run again and log it" % (log, commits[last_code].sha[:7]))
    changed = dirty_code(root)
    if changed:
        problems.append("uncommitted changes to %s" % ", ".join(changed[:3]))
    return verdict(problems, "%d run(s) logged; last test run green and logged after the last code commit; no uncommitted code" % len(runs))


def check_loop(root: Path, commits: list, start: int = 0) -> tuple:
    if LAYOUT.off:
        return records_off()
    text = read(root, LAYOUT.goal)
    if not text:
        return "FAIL", "%s not found" % LAYOUT.goal
    lines = text.split("\n")
    where = {}
    problems = []
    for label in GOAL_LABELS:
        hits = [i for i, ln in enumerate(lines) if re.match(r"^\s*(?:[-*]\s*)?(?:\*\*)?%s(?:\*\*)?\s*:" % label, ln)]
        if len(hits) != 1:
            problems.append("%s appears %d times, want once" % (label, len(hits)))
        else:
            where[label] = hits[0]
    if len(where) == len(GOAL_LABELS):
        if [where[k] for k in GOAL_LABELS] != sorted(where.values()):
            problems.append("labels are not in the order %s" % ", ".join(GOAL_LABELS))
        else:
            section = lines[where["MEASURABLE"] + 1: where["ACHIEVABLE"]]
            checks = [ln for ln in section if re.match(r"^\s*\d+[.)]\s+\S", ln)]
            if not checks:
                problems.append("MEASURABLE has no numbered check")
            for ln in checks:
                if not re.search(r"`[^`]+`", ln):
                    problems.append("a check names no command in backticks: %s" % short(ln.strip(), 50))
    blocked = parse_log(read(root, LAYOUT.log))[2]
    if blocked is not None and not blocked:
        problems.append("BLOCKED: names nothing; say what is missing")
    return verdict(problems, "five labelled lines, %s numbered check(s) with commands%s" % (
        len([ln for ln in lines if re.match(r"^\s*\d+[.)]\s+\S", ln)]), "; ended BLOCKED with the missing item named" if blocked else ""))


def bans_agents_md(card: str) -> bool:
    """Whether the goal card says, in one of the listed forms, to write no AGENTS.md."""
    return NO_AGENTS_MD.search(card) is not None


def agents_md_written(root: Path, commits: list) -> list:
    """The AGENTS.md files (any case, any folder) still there that the run's commits touched or that are uncommitted."""
    code, out = git(root, "status", "--porcelain", "-z", "-uall")
    entries = out.split("\0") if code == 0 else []
    uncommitted, skip = [], False
    for entry in entries:
        if skip:  # the old name of a rename or a copy
            skip = False
        elif len(entry) > 3:
            uncommitted.append(entry[3:])
            skip = entry[0] in "RC" or entry[1] in "RC"
    paths = {p for c in commits for p in c.paths()} | set(uncommitted)
    return sorted(p for p in paths if p.split("/")[-1].lower() == "agents.md" and (root / p).is_file())


def own_root_unchanged(root: Path, agents: str, commits: list) -> bool:
    """Your own root (no starter, no contract), left unchanged."""
    t = agents.lstrip("\ufeff")
    lines = t.split("\n")
    return (t.strip() > "" and lines[0].rstrip() != CONTRACT_TITLE and "# DOX framework" not in [ln.rstrip() for ln in lines]
            and "AGENTS.md" not in agents_md_written(root, commits))


def limits_paths(card: str) -> bool:
    """Whether the goal card holds a check that limits the changed paths: a backtick span with git, then diff, then --name-only or --name-status."""
    return any(PATH_LIMIT.search(span) for span in SPAN.findall(card))


def readme_touched(root: Path, commits: list) -> bool:
    """Whether the root README.md is a path of the run's commits or of an uncommitted change (staged, unstaged, untracked; both names of a rename)."""
    code, out = git(root, "status", "--porcelain", "-z", "-uall")
    entries = out.split("\0") if code == 0 else []
    uncommitted, old = set(), False
    for entry in entries:
        if old:  # the old name of a rename or a copy
            uncommitted.add(entry)
            old = False
        elif len(entry) > 3:
            uncommitted.add(entry[3:])
            old = entry[0] in "RC" or entry[1] in "RC"
    return "README.md" in uncommitted or any("README.md" in c.paths() for c in commits)


def check_delivery(root: Path, commits: list, start: int = 0) -> tuple:
    problems = []
    agents, readme = read(root, "AGENTS.md"), read(root, "README.md")
    card = "" if LAYOUT.off else read(root, LAYOUT.goal)
    banned = bans_agents_md(card)
    own = not banned and own_root_unchanged(root, agents, commits)
    if banned:
        written = agents_md_written(root, commits)
        if written:
            problems.append("the goal card says to write no AGENTS.md, and the run wrote %s" % ", ".join(written[:3]))
    elif not agents:
        problems.append("no root AGENTS.md")
    elif not (own or re.search(r"(?i)\bbuild\b", agents) and re.search(r"(?i)\btests?\b", agents) and len(re.findall(r"`[^`\n]+`|```", agents)) >= 2):
        problems.append("AGENTS.md does not give a build command and a test command")
    note = ""
    if not readme:
        note = "no README.md"
    elif not (re.search(r"(?i)\brun\b", readme) and re.search(r"`[^`\n]+`|```", readme)):
        note = "README.md gives no run command"
    # A README.md the card's path limit leaves out and the run did not touch is a note (issue 1442).
    limited = limits_paths(card) and "README.md" not in card
    if note != "" and not (limited and not readme_touched(root, commits)):
        problems.append(note)
        note = ""
    # The run ends with the harness's own `harness: turn N` commit for whatever the model left uncommitted. It is not the model's delivery commit.
    code, message = git(root, "log", "-1", "--format=%B", "--invert-grep", "--grep=^harness: turn [0-9][0-9]*$")
    if code != 0 or not commits:
        problems.append("no commit")
    else:
        subject, _, body = message.strip().partition("\n")
        if len(subject) > 72:
            problems.append("the last commit subject is %d characters, over 72" % len(subject))
        if not body.strip():
            problems.append("the last commit has no body (what, why, evidence)")
        elif not EVIDENCE.search(body):
            problems.append("the last commit body names no test evidence")
    ok = (("no AGENTS.md written, as the goal card says; " if banned else "your own AGENTS.md, unchanged by the run (no build or test command asked); "
           if own else "AGENTS.md with build and test, ") + "README.md with run, last commit with subject and body")
    if note != "":
        note = README_NOTE + note
        ok, problems = short(ok.replace("README.md with run, ", "") + "; " + note), problems + [note] * bool(problems)
    return verdict(problems, ok)


def holds_secret(name: str, rx, text: str) -> bool:
    """Whether the text holds a secret of this shape. A password that is only a placeholder is not one."""
    for found in rx.finditer(text):
        if name == "url-with-password" and PLACEHOLDER.match(found.group("pw")):
            continue
        return True
    return False


def secret_hits(root: Path) -> list:
    """The secret scan's hits in the root AGENTS.md and README.md and the files under docs/ and the three record folders."""
    paths = ["AGENTS.md", "README.md"]
    moved = () if LAYOUT.off else (LAYOUT.records, LAYOUT.research_dir, LAYOUT.context_dir)
    for folder in ("docs",) + moved:
        if (root / folder).is_dir():
            paths += [p.relative_to(root).as_posix() for p in sorted((root / folder).rglob("*")) if p.is_file() and p.relative_to(root).as_posix() not in paths]
    hits = []
    for rel in paths:
        path = root / rel
        if not path.is_file() or path.stat().st_size > 1024 * 1024:
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        hits += ["%s (%s)" % (rel, name) for name, rx in SECRETS if holds_secret(name, rx, text)]
    return hits


# Issue 1476: a cleanup trap of a run's script removes exactly a temp folder the script made and checked. A failed `mktemp -d` prints nothing, so
# `"$(mktemp -d)/name"` becomes `/name`, and a trap that removes its parent removes `/`. The rule is static: it reads the text and runs nothing.
SHELLS = ("sh", "bash", "dash", "ksh", "zsh")
DECLARE = ("local", "export", "readonly", "declare")


def is_shell_script(rel: str, text: str) -> bool:
    """A name ending .sh or .bash, or a first line `#!` that names one of SHELLS (as the program or after env)."""
    if rel.lower().endswith((".sh", ".bash")):
        return True
    first = text.split("\n", 1)[0]
    if not first.startswith("#!"):
        return False
    words = first[2:].split()
    names = [w.rsplit("/", 1)[-1] for w in words[:2]]
    return bool(names) and (names[0] in SHELLS or names[0] == "env" and len(names) > 1 and names[1] in SHELLS)


def shell_words(text: str) -> list:
    """The words of one command line: blanks split them outside quotes, `$( )` and backquotes; each word keeps its quotes. A `;`, `&` or `|` outside
    them ends a word and is a word of its own, except an `&` of a redirection (`2>&1`, `&>`), which stays in its word."""
    words, cur, i, n = [], "", 0, len(text)
    while i < n:
        c = text[i]
        if c in " \t":
            if cur:
                words.append(cur)
            cur, i = "", i + 1
            continue
        if c in ";&|" and not (c == "&" and (text[i - 1:i] in (">", "<") or text[i + 1:i + 2] == ">")):
            if cur:
                words.append(cur)
            cur, i = "", i + 1
            words.append(c)
            continue
        j = skip_quoted(text, i)
        cur, i = cur + text[i:j], j
    if cur:
        words.append(cur)
    return words


def skip_quoted(text: str, i: int) -> int:
    """The index after the one unit at i: a single-quoted or double-quoted string, `$( )`, a backquoted part, an escape or one character."""
    c, n = text[i], len(text)
    if c == "\\":
        return min(i + 2, n)
    if c == "'":
        j = text.find("'", i + 1)
        return n if j < 0 else j + 1
    if c == "`":
        j = i + 1
        while j < n and text[j] != "`":
            j += 2 if text[j] == "\\" else 1
        return min(j + 1, n)
    if c == "$" and text[i + 1:i + 2] == "(":
        depth, j = 1, i + 2
        while j < n and depth:
            if text[j] == "(":
                depth, j = depth + 1, j + 1
            elif text[j] == ")":
                depth, j = depth - 1, j + 1
            elif text[j] in "'\"`\\":
                j = skip_quoted(text, j)
            else:
                j += 1
        return j
    if c == '"':
        j = i + 1
        while j < n and text[j] != '"':
            if text[j] == "\\":
                j += 2
            elif text[j] == "`" or text[j:j + 2] == "$(":
                j = skip_quoted(text, j)
            else:
                j += 1
        return min(j + 1, n)
    return i + 1


def unquote_single(word: str) -> str:
    """The action of a trap: a single-quoted word loses its quotes; a double-quoted one too, with `\\"` and `\\\\` read as the shell reads them; any other
    word is kept."""
    if len(word) >= 2 and word[0] == word[-1] == "'":
        return word[1:-1]
    if len(word) >= 2 and word[0] == word[-1] == '"':
        return word[1:-1].replace('\\"', '"').replace("\\\\", "\\")
    return word


def strip_comment(line: str) -> str:
    """The line before a `#` that starts a word outside quotes."""
    i, n = 0, len(line)
    while i < n:
        if line[i] == "#" and (i == 0 or line[i - 1] in " \t;&|("):
            return line[:i]
        i = skip_quoted(line, i) if line[i] in "'\"`\\$" else i + 1
    return line


def is_redirection(word: str) -> tuple:
    """(whether the word is a redirection, whether its file is the next word): an optional fd number, then `>`, `>>`, `<`, `&>`, `>&` or `<&`."""
    body = word.lstrip("0123456789")
    for op in ("&>>", "&>", ">>", ">&", "<&", ">", "<"):
        if body.startswith(op):
            return True, body == op
    return False, False


def removals(command: str) -> list:
    """The target words of each recursive `rm` in a command: `rm` (or a path ending `/rm`) with -r, -R, a cluster holding r or R, or --recursive;
    `--` ends the options; a redirection and its file are no target."""
    words, found, i = shell_words(command), [], 0
    while i < len(words):
        if words[i].rsplit("/", 1)[-1] != "rm":
            i += 1
            continue
        j, recursive, targets, options, skip = i + 1, False, [], True, False
        while j < len(words) and words[j] not in (";", "&", "|"):
            w = words[j]
            redirect, alone = is_redirection(w)
            if skip or redirect:
                skip = redirect and alone
            elif options and w == "--":
                options = False
            elif options and w.startswith("--"):
                recursive = recursive or w == "--recursive"
            elif options and w.startswith("-") and len(w) > 1:
                recursive = recursive or "r" in w[1:] or "R" in w[1:]
            else:
                targets.append(w)
            j += 1
        if recursive:
            found.append(targets)
        i = j
    return found


def is_name(word: str) -> bool:
    return bool(word) and not word[0].isdigit() and all(c.isascii() and (c.isalnum() or c == "_") for c in word)


def assigned_names(line: str) -> list:
    """The names a line assigns: a name right before `=` or `+=` (not `==`) at the start of the line or after a blank, `;`, `&`, `|`, `(` or `!`."""
    names = []
    for i, c in enumerate(line):
        if c != "=" or line[i + 1:i + 2] == "=":
            continue
        end = i - (line[i - 1:i] == "+")
        j = end
        while j > 0 and line[j - 1].isascii() and (line[j - 1].isalnum() or line[j - 1] == "_"):
            j -= 1
        if is_name(line[j:end]) and (j == 0 or line[j - 1] in " \t;&|(!"):
            names.append(line[j:end])
    return names


def is_mktemp_d(value: str) -> bool:
    """Whether an assigned value is one `mktemp -d` command substitution, quoted or not, with any options or template."""
    if len(value) >= 2 and value[0] == '"' and skip_quoted(value, 0) == len(value):
        value = value[1:-1]
    if not (value.startswith("$(") and skip_quoted(value, 0) == len(value)):
        return False
    words = shell_words(value[2:-1])
    return (bool(words) and words[0] == "mktemp" and not any(w in (";", "&", "|") for w in words)
            and any(w == "--directory" or (w.startswith("-") and not w.startswith("--") and "d" in w[1:]) for w in words[1:]))


def stops_after(words: list, k: int) -> bool:
    """Whether words[k:] begin `|| exit` or `|| { ... exit ...; }` (`return` is no stop)."""
    if words[k:k + 2] != ["|", "|"]:
        return False
    rest = words[k + 2:]
    if rest[:1] == ["exit"]:
        return True
    if rest[:1] != ["{"]:
        return False
    end = rest.index("}") if "}" in rest else len(rest)
    return "exit" in rest[1:end]


def errexit_before(lines: list, n: int) -> bool:
    """Whether `set -e` or `set -o errexit` (also in a cluster) holds at line n: set on an earlier line and not unset by `set +e` or `set +o errexit`."""
    on = False
    for line in lines[:n - 1]:
        words = shell_words(line)
        for k, w in enumerate(words):
            if w != "set" or (k and words[k - 1] not in (";", "&", "|")):
                continue
            j = k + 1
            while j < len(words) and words[j][:1] in ("-", "+") and words[j] not in ("-", "+", "--"):
                opt = words[j]
                if opt[1:] == "o":
                    if words[j + 1:j + 2] == ["errexit"]:
                        on = opt[0] == "-"
                    j += 2
                    continue
                if "e" in opt[1:]:
                    on = opt[0] == "-"
                j += 1
    return on


def if_not_exits(lines: list, n: int, words: list, k: int) -> bool:
    """Whether the assignment at words[k] of line n is `if ! X=...; then` and the then part holds `exit` before `else`, `elif` or `fi`."""
    if k != 2 or words[:2] != ["if", "!"]:
        return False
    rest = words[k + 1:] + [w for line in lines[n:] for w in shell_words(line)]
    seen = False
    for w in rest:
        if w == "then":
            seen = True
        elif w in ("else", "elif", "fi"):
            return False
        elif w == "exit" and seen:
            return True
    return False


def later_test(lines: list, n: int, name: str) -> int:
    """The first line after n with `[ -d "$X" ]`, `test -d "$X"`, `[ -n "$X" ]` or the `[[ ]]` form, then `|| exit`; 0 for none."""
    refs = ('"$%s"' % name, '"${%s}"' % name)
    for m in range(n + 1, len(lines) + 1):
        words = shell_words(lines[m - 1])
        for k, w in enumerate(words):
            close = {"[": "]", "[[": "]]"}.get(w)
            test = words[k + 1:k + 2] in (["-d"], ["-n"]) and words[k + 2:k + 3] != [] and words[k + 2] in refs
            if close and test and words[k + 3:k + 4] == [close] and stops_after(words, k + 4):
                return m
            if w == "test" and test and stops_after(words, k + 3):
                return m
    return 0


def temp_folders(lines: list) -> dict:
    """name -> the line from which a failed `mktemp -d` stops the script, for each name assigned once, by a plain assignment of one `mktemp -d`. On the
    line itself: `|| exit`, `if ! X=...; then exit`, or `set -e` before it; with `local`, `export`, `readonly` or `declare` on the line only a later test counts."""
    assigned = {}
    for n, line in enumerate(lines, 1):
        for name in assigned_names(line):
            assigned.setdefault(name, []).append(n)
    found = {}
    for name, at in assigned.items():
        if len(at) != 1:
            continue
        n = at[0]
        words = shell_words(lines[n - 1])
        k = next((i for i, w in enumerate(words) if w.startswith(name + "=")), -1)
        if k < 0 or not is_mktemp_d(words[k][len(name) + 1:]):
            continue
        declared = any(w in DECLARE for w in words[:k])
        if not declared and (stops_after(words, k + 1) or if_not_exits(lines, n, words, k) or errexit_before(lines, n)):
            found[name] = n
        elif later_test(lines, n, name):
            found[name] = later_test(lines, n, name)
    return found


def var_refs(word: str) -> list:
    """The names a word expands, `$X` or `${X...}`, in order."""
    names = []
    for i, c in enumerate(word):
        if c != "$":
            continue
        j = i + 1 + (word[i + 1:i + 2] == "{")
        e = j
        while e < len(word) and word[e].isascii() and (word[e].isalnum() or word[e] == "_"):
            e += 1
        if is_name(word[j:e]):
            names.append(word[j:e])
    return names


def functions(lines: list) -> dict:
    """name -> the line numbers of its body, for each `name() {` or `function name` of the file (the lines from the definition to its closing brace)."""
    found = {}
    for n, line in enumerate(lines, 1):
        words = shell_words(strip_comment(line))
        name = ""
        if len(words) >= 2 and words[0] == "function":
            name = words[1][:-2] if words[1].endswith("()") else words[1]
        elif words and words[0].endswith("()"):
            name = words[0][:-2]
        elif len(words) >= 2 and words[1] == "()":
            name = words[0]
        if not is_name(name) or name in found:
            continue
        depth, opened, body = 0, False, []
        for m in range(n, len(lines) + 1):
            body.append(m)
            for w in shell_words(strip_comment(lines[m - 1])):
                depth += (w == "{") - (w == "}")
                opened = opened or w == "{"
            if opened and depth <= 0:
                break
        found[name] = body
    return found


def judge_target(word: str, folders: dict, trap_line: int) -> str:
    """Why a target of a cleanup trap set on `trap_line` can remove more than a checked temp folder; "" when it is exactly `"$X"` or `"${X}"` of one."""
    bare = word.replace('"', "").replace("'", "")
    refs = var_refs(word)
    named = '"$%s"' % refs[0] if refs else word
    if bare.strip("/*") == "":
        return "removes /"
    if "dirname" in word or "%/" in word or bare.rstrip("/").endswith(".."):
        return "removes a parent of %s" % named
    if not refs:
        return "removes %s" % word
    if '"' not in word:
        return "%s unquoted" % refs[0]
    if word not in ('"$%s"' % refs[0], '"${%s}"' % refs[0]):
        return "removes more than %s" % named
    if refs[0] not in folders:
        return "%s is not a checked mktemp -d folder" % refs[0]
    if folders[refs[0]] > trap_line:
        return "trap set before %s is checked" % refs[0]
    return ""


def trap_findings(rel: str, text: str) -> list:
    """The findings of one shell script: one per target of a recursive `rm` in a trap's action (or in the body of the function the action names)."""
    lines = text.split("\n")
    folders, defined, found = temp_folders(lines), functions(lines), []
    for n, line in enumerate(lines, 1):
        words = shell_words(strip_comment(line))
        for k, w in enumerate(words):
            if w != "trap" or (k and words[k - 1] not in (";", "&", "|")):
                continue
            at = k + 1 + (words[k + 1:k + 2] == ["--"])
            if at >= len(words) or words[at].startswith("-"):
                continue
            parts = shell_words(unquote_single(words[at]))
            body = defined.get(parts[0], []) if len(parts) == 1 else []
            places = [(m, strip_comment(lines[m - 1])) for m in body] if body else [(n, unquote_single(words[at]))]
            for m, command in places:
                for targets in removals(command):
                    for target in targets:
                        why = judge_target(target, folders, n)
                        if why:
                            found.append("cleanup trap in %s:%d can remove / or a folder the script did not make (%s)" % (rel, m, why))
    return found


def cleanup_trap_hits(root: Path, paths) -> list:
    """Issue 1476: the findings of the cleanup traps in the shell scripts among `paths` (files of the working tree, at most 1 MiB, no link)."""
    hits = []
    for rel in paths:
        path = root / rel
        try:
            if path.is_symlink() or not path.is_file() or path.stat().st_size > 1024 * 1024:
                continue
            text = path.read_bytes().decode("utf-8", "replace")
        except OSError:
            continue
        if is_shell_script(rel, text):
            hits += trap_findings(rel, text)
    return hits


NO_RUN_BASE = "no base named and none in the reflog, so no script outside the records folder is judged for a cleanup trap"


def own_script_commits(root: Path, commits: list):
    """The commits whose paths a cleanup trap is judged in: the run's own first-parent commits (issue 1474) after the named base, else after the
    reflog's base, as LC-4 of the quick path reads them (`quick_commits`); None when there is no base of either kind."""
    if not NAMED[0]:
        base = reflog_base(root)
        if not base:
            return None
        if base != "-":
            own = first_parent(root, base)
            commits = commits[start_index(root, commits, base):]
            return list(commits) if own is None else [c for c in commits if c.sha in own]
    return own_commits(commits)


def trap_problems(root: Path, commits: list) -> tuple:
    """(problems, note) of the cleanup traps: one finding and "and N more" when there are N others (issue 1476), and the note that no script
    outside the records folder was judged when there is no base."""
    own = own_script_commits(root, commits)
    hits = cleanup_trap_hits(root, run_scripts(root, own or []))
    found = [hits[0] + (" and %d more" % (len(hits) - 1) if len(hits) > 1 else "")] if hits else []
    return found, (NO_RUN_BASE if own is None else "")


def run_scripts(root: Path, commits: list) -> list:
    """The files a cleanup trap is judged in: every file under the records base folder (and the folder that takes its place), with records off too,
    and every path the given commits touched; sorted."""
    paths = {p for c in commits for p in c.paths()}
    for folder in {LAYOUT.base} | ({LAYOUT.folder} if LAYOUT.kind == "moved" else set()):
        top = root / folder
        if top.is_dir() and not top.is_symlink():
            paths |= {p.relative_to(root).as_posix() for p in sorted(top.rglob("*")) if p.is_file()}
    return sorted(paths)


def quick_commits(root: Path, commits: list) -> list:
    """The commits LC-4 of the quick path judges (check_tests_kept_quick): after the named base, else after the reflog's; none with no base."""
    if NAMED[0]:
        return commits
    base = reflog_base(root)
    if base == "-":
        return commits
    return commits[start_index(root, commits, base):] if base else []


def check_order(root: Path, commits: list, start: int = 0) -> tuple:
    problems = ["secret-shaped string in %s" % h for h in secret_hits(root)[:3]]
    traps, note = trap_problems(root, commits)
    tail = "; " + note if note else ""
    if LAYOUT.off:
        problems += traps
        return ("FAIL", short("; ".join(problems), ORDER_CHARS)) if problems else ("NA", "records off (%s says off); no secret-shaped string in AGENTS.md, README.md or docs/" % LAYOUT.locator + tail)
    commits = own_commits(commits)
    code_at = first_code(commits)
    if code_at < 0:
        problems += traps
        return ("FAIL", short("; ".join(problems), ORDER_CHARS)) if problems else ("NA", "no code in the history; records hold no secret-shaped string" + tail)
    research, index = LAYOUT.research_dir, LAYOUT.context_index
    notes = [i for i, c in enumerate(commits) if any((p.startswith(research + "/") and p.endswith(".md")) or p == index for p in c.paths())]
    if not notes:
        problems.append("no research note or context index in the history")
    elif notes[0] > code_at:
        problems.append("the first code commit (%s) comes before the first research or context commit (%s): name the missed order in your last message; do not rewrite history" % (
            commits[code_at].sha[:7], commits[notes[0]].sha[:7]))
    return verdict(problems + traps, "research or context first (%s), then code (%s); records hold no secret-shaped string" % (
        commits[notes[0]].sha[:7] if notes else "-", commits[code_at].sha[:7]) + tail, ORDER_CHARS)


# ---------------------------------------------------------------- the structure mode (the pack as installed, no records)
def inside(root: Path, path: Path) -> bool:
    """Whether the file, with every link followed, is below root."""
    try:
        path.resolve().relative_to(root.resolve())
        return True
    except (OSError, ValueError):
        return False


def structure_contract(root: Path) -> tuple:
    """ST-1: AGENTS.md holds the contract title, then the eight numbered steps in order (a project part may follow)."""
    if (root / "AGENTS.md").exists() and not inside(root, root / "AGENTS.md"):
        return "FAIL", "AGENTS.md is a link to a file outside the folder"
    text = read(root, "AGENTS.md")
    if not text:
        return "FAIL", "AGENTS.md not found (the installer writes it, or the contract is added to the project AGENTS.md)"
    lines = text.split("\n")
    start = next((i for i, ln in enumerate(lines) if ln.strip() == CONTRACT_TITLE), -1)
    if start < 0:
        return "FAIL", "AGENTS.md has no line `%s`: the contract is not in it" % CONTRACT_TITLE
    problems, at = [], start
    for number, name in enumerate(STEP_NAMES, start=1):
        step = re.compile(r"^%d\. %s\b" % (number, re.escape(name)))
        found = next((i for i in range(at + 1, len(lines)) if step.match(lines[i])), -1)
        if found < 0:
            problems.append("step %d `%s` not found in order" % (number, name))
        else:
            at = found
    return verdict(problems, "the contract title and its %d steps, in order" % len(STEP_NAMES))


def frontmatter(text: str) -> dict:
    """The `key: value` lines between the opening `---` line and the next one; empty when the file does not start with frontmatter."""
    lines = text.lstrip("\ufeff").split("\n")
    if not lines or lines[0].strip() != "---":
        return {}
    fields = {}
    for ln in lines[1:]:
        if ln.strip() == "---":
            return fields
        m = re.match(r"^([A-Za-z][A-Za-z0-9_-]*):\s*(.*)$", ln)
        if m:
            fields[m.group(1)] = m.group(2).strip()
    return {}


def structure_skills(root: Path) -> tuple:
    """ST-2: the seven skills: each folder has a SKILL.md with frontmatter `name` equal to the folder and a `description` of 1,024 characters or fewer, in 60 lines or fewer."""
    problems = []
    for name in SKILL_NAMES:
        folder = "lifecycle-" + name
        rel = "%s/%s/SKILL.md" % (SKILL_DIR, folder)
        path = root / rel
        if not path.is_file() or not inside(root, path):
            problems.append("%s not found in this folder (a missing file, or a link to a file outside it)" % rel)
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        fields = frontmatter(text)
        if not fields:
            problems.append("%s has no frontmatter" % rel)
            continue
        if fields.get("name") != folder:
            problems.append("%s: name is %r, want %r" % (rel, fields.get("name", ""), folder))
        description = fields.get("description", "")
        shown = description.strip("\"' ")
        if not shown or shown[0] in "|>":
            problems.append("%s has no single-line description" % rel)
        elif len(description) > DESCRIPTION_MAX:
            problems.append("%s: description is %d characters, over %d" % (rel, len(description), DESCRIPTION_MAX))
        if text.count("\n") + 1 > SKILL_LINES_MAX:  # a final newline counts as one more line
            problems.append("%s has more than %d lines" % (rel, SKILL_LINES_MAX))
    return verdict(problems, "%d skills, each with its name, a description and at most %d lines" % (len(SKILL_NAMES), SKILL_LINES_MAX))


def structure_script(root: Path) -> tuple:
    """ST-3: the self-check script sits beside the skill that names it."""
    path = root / SCRIPT_REL
    if not path.is_file() or not inside(root, path):
        return "FAIL", "%s not found in this folder (a missing file, or a link to a file outside it)" % SCRIPT_REL
    if path.stat().st_size == 0:
        return "FAIL", "%s is empty" % SCRIPT_REL
    return "PASS", "%s is installed (%d bytes)" % (SCRIPT_REL, path.stat().st_size)


STRUCTURE = [("ST-1", "contract", structure_contract), ("ST-2", "skills", structure_skills), ("ST-3", "script", structure_script)]


def main_structure(repo: str) -> int:
    root = Path(repo)
    if not root.is_dir():
        print("LIFECYCLE-STRUCTURE ERROR %s is not a directory" % root)
        return 2
    results = []
    for ident, name, fn in STRUCTURE:
        try:
            status, value = fn(root)
        except Exception as exc:  # a crashed check is a failed check, never a traceback in the log
            status, value = "FAIL", "the check crashed: %s: %s" % (type(exc).__name__, exc)
        results.append((ident, status))
        print("%s %s %s: %s" % (ident, name, status, value))
    failed = [i for i, s in results if s == "FAIL"]
    print("LIFECYCLE-STRUCTURE %s%s pass=%d fail=%d" % ("FAIL" if failed else "PASS", " " + ",".join(failed) if failed else "", len(results) - len(failed), len(failed)))
    return 1 if failed else 0


FLOW_LINES = {"Flow: quick": "quick", "Flow: full": "full"}
QUICK_NA = "the quick path writes no records"


def last_message(root: Path) -> tuple:
    return git(root, "log", "-1", "--format=%B", "--invert-grep", "--grep=^harness: turn [0-9][0-9]*$")


def declared_flow(root: Path) -> str:
    code, message = last_message(root)
    lines = [line.strip() for line in message.splitlines() if line.strip()] if code == 0 else []
    return FLOW_LINES.get(lines[-1], "") if lines else ""


def without_flow_line(message: str) -> str:
    lines = message.strip().splitlines()
    if lines and lines[-1].strip() in FLOW_LINES:
        lines = lines[:-1]
    return "\n".join(lines).strip()


def check_quick_na(root: Path, commits: list, start: int = 0) -> tuple:
    return ("NA", QUICK_NA)


NAMED = ("", "")  # the base main() read (--base or the goal card) and where from
OWN = None  # the full ids of the run's own first-parent commits main() read (first_parent), or None when git could not list them


def check_tests_kept_quick(root: Path, commits: list, start: int = 0) -> tuple:
    """LC-4 on the quick path, which has no card: after the named base, else the reflog's; NA with neither."""
    base, src = NAMED
    if not base:
        base, src = reflog_base(root), "the reflog"
        if base == "-":
            return check_tests_kept(root, commits, start)
        if not base:
            return "NA", "no base known (no --base, no commit in the reflog): pass --base <the commit your work started from>"
        start = start_index(root, commits, base)
    status, value = check_tests_kept(root, commits, start)
    return status, "%s (since %s, from %s)" % (value, base[:7], src)


def check_delivery_quick(root: Path, commits: list, start: int = 0) -> tuple:
    """LC-7 on the quick path (Q4, Q5)."""
    problems = []
    if not (read(root, "AGENTS.md") or read(root, "README.md")):
        problems.append("no root AGENTS.md or README.md")
    code, message = last_message(root)
    if code != 0 or not commits:
        problems.append("no commit")
    else:
        subject, _, body = without_flow_line(message).partition("\n")
        if len(subject) > 72:
            problems.append("the last commit subject is %d characters, over 72" % len(subject))
        if not body.strip():
            problems.append("the last commit has no body (what, why, evidence)")
        elif not EVIDENCE.search(body):
            problems.append("the last commit body names no test evidence")
    return verdict(problems, "AGENTS.md or README.md, last commit with subject and body (the quick path)")


def check_order_quick(root: Path, commits: list, start: int = 0) -> tuple:
    traps, note = trap_problems(root, commits)
    problems = ["secret-shaped string in %s" % h for h in secret_hits(root)[:3]] + traps
    return ("FAIL", short("; ".join(problems), ORDER_CHARS)) if problems else ("NA", QUICK_NA + "; no secret-shaped string in AGENTS.md, README.md or docs/" + ("; " + note if note else ""))


QUICK = {"LC-1": check_quick_na, "LC-2": check_quick_na, "LC-3": check_quick_na, "LC-4": check_tests_kept_quick, "LC-5": check_quick_na, "LC-6": check_quick_na,
         "LC-7": check_delivery_quick, "LC-8": check_order_quick}


def dox_lint_line(root: Path) -> str:
    """Issue 578: the result of the DOX lint when the root names it under Verification, else "". It joins no check. The repository's own
    scripts/dox_lint.py runs when it is there, the gate the root names; else the pack's copy beside this script. Beside a FAIL or an NA the line names
    the repository's copy; a PASS always says which copy ran."""
    if not re.search(r"(?ms)^## Verification\s*$((?!^#{1,2} ).)*?" + re.escape(DOX_LINT_NAME), read(root, "AGENTS.md")):
        return ""
    own = root / DOX_LINT_NAME
    lint, which = (own, "the repository's") if own.is_file() else (Path(__file__).resolve().parents[2] / "lifecycle-delivery" / "references" / "dox_lint.py", "the pack's")
    if not lint.is_file():
        return "DOX-LINT NA the pack's lint is not beside this script"
    named = " (the repository's copy of %s ran)" % DOX_LINT_NAME if own.is_file() else ""
    try:
        done = subprocess.run([sys.executable, "-I", "-B", str(lint), str(root)], capture_output=True, text=True)  # nosec B603: argument list, no shell, the DOX lint  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here, no shell; the interpreter runs the DOX lint the root names
    except (OSError, subprocess.SubprocessError) as exc:
        return "DOX-LINT NA the lint could not run: %s%s" % (type(exc).__name__, named)
    first = [line[10:] for line in done.stdout.split("\n") if line.startswith("DOX FAIL: ")]
    if done.returncode == 0:
        return "DOX-LINT PASS (%s named under Verification; %s copy ran: DOX PASS)" % (DOX_LINT_NAME, which)
    return "DOX-LINT FAIL " + short(first[0]) + named if first else "DOX-LINT NA the lint ended with exit %d%s" % (done.returncode, named)


CHECKS = [("LC-1", "research", check_research), ("LC-2", "context", check_context), ("LC-3", "red-first", check_red_first),
          ("LC-4", "tests-kept", check_tests_kept), ("LC-5", "build-test", check_build_test), ("LC-6", "loop", check_loop),
          ("LC-7", "delivery", check_delivery), ("LC-8", "order", check_order)]


def main(argv: list) -> int:
    # No abbreviations: `--struct` must not run the install check where the tool log shows a flag that the harness does not recognise as `--structure`.
    parser = argparse.ArgumentParser(description="Check your own lifecycle records before your last message.", allow_abbrev=False)
    parser.add_argument("--repo", default=".", help="the repository (default: the current directory)")
    parser.add_argument("--base", default="", help="the commit the work started from (default: the Base commit line of the goal card, else none)")
    parser.add_argument("--structure", action="store_true", help="check that the pack is installed (needs no records and no git); this is not the self-check")
    parser.add_argument("--flow", choices=("auto", "quick", "full"), default="auto",
                        help="the flow to check (default: the Flow line of the last commit)")
    args = parser.parse_args(argv)
    if args.structure:
        if args.base:
            print("LIFECYCLE-STRUCTURE ERROR --base belongs to the records check, not to --structure")
            return 2
        return main_structure(args.repo)
    start = Path(args.repo)
    if not start.is_dir():
        print("LIFECYCLE-CHECK ERROR %s is not a directory" % start)
        return 2
    code, top = git(start, "rev-parse", "--show-toplevel")
    if code != 0 or not top.strip():
        print("LIFECYCLE-CHECK ERROR %s is not a git repository" % start)
        return 2
    root = Path(top.strip())
    global LAYOUT, NAMED, OWN
    try:
        folder = choose_base(root)
    except RecordsFolderError as exc:
        print("LIFECYCLE-CHECK ERROR %s" % exc)
        return 2
    kind, value = read_locator(root, folder)
    if kind == "invalid":
        print("LIFECYCLE-CHECK ERROR %s/%s %s" % (folder, LOCATOR_NAME, value))
        return 2
    LAYOUT = Layout(kind, value, folder)
    base, problem = named_base(root, args.base)
    if problem:
        print("LIFECYCLE-CHECK ERROR %s" % problem)
        return 2
    NAMED = (base, "--base" if args.base else LAYOUT.goal)
    commits = history(root)
    start = start_index(root, commits, base)
    OWN = first_parent(root, base)
    if kind != "default" or folder != DEFAULT_BASE:
        print(LAYOUT.line())
    declared = "" if args.flow != "auto" else declared_flow(root)
    flow = args.flow if args.flow != "auto" else (declared or "full")
    source = "--flow" if args.flow != "auto" else ("the Flow line of the last commit" if declared else "no Flow line in the last commit: the eight steps are checked")
    print("FLOW %s (%s)" % (flow, source))
    results = []
    for ident, name, full_fn in CHECKS:
        fn = QUICK.get(ident, full_fn) if flow == "quick" else full_fn
        try:
            status, value = fn(root, commits[start:], start)
        except Exception as exc:  # a crashed check is a failed check, never a traceback in the log
            status, value = "FAIL", "the check crashed: %s: %s" % (type(exc).__name__, exc)
        results.append((ident, status))
        print("%s %s %s: %s" % (ident, name, status, value))
    failed = [i for i, s in results if s == "FAIL"]
    counts = "pass=%d na=%d fail=%d" % tuple(sum(1 for _, s in results if s == k) for k in ("PASS", "NA", "FAIL"))
    dox = dox_lint_line(root)
    if dox:
        print(dox)
    print("LIFECYCLE-CHECK %s%s %s" % ("FAIL" if failed else "PASS", " " + ",".join(failed) if failed else "", counts))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
