#!/usr/bin/env python3
"""lifecycle_check.py: check your own lifecycle records before your last message.

It reads the records of this repository, its AGENTS.md and README and the git history, and prints one line per check:

  LC-1 research, LC-2 context, LC-3 red-first, LC-4 tests-kept, LC-5 build-test, LC-6 loop, LC-7 delivery: the list in SKILL.md says what each asks
  LC-8 order       research or context, before the first code commit (else a note); no secret-shaped string in the records; no cleanup trap that removes more than a checked temp folder

A `note:` in a value fails nothing: it names a missed order, which no later commit can mend, or a skip or a root file that was put back.

The first line of `.ham/records` may be `off` or a folder that takes the place of .ham: a `LAYOUT ...` line then comes first, and with `off` the checks that need a
record are NA. Any other value, or records both in .ham and in the folder of earlier runs, is `LIFECYCLE-CHECK ERROR ...` and exit 2.

A first line `FLOW <quick|full> (<why>)` names the flow checked: the `Flow:` last line of your last commit, or `--flow`; else the eight steps.
The quick path writes no records: LC-1, 2, 3, 5 and 6 are NA, LC-4 judges the run's commits (after the base below, else the reflog's; NA with none),
LC-7 wants AGENTS.md or README.md and a commit body with evidence, LC-8 scans AGENTS.md, README.md and docs/ for secrets.
LC-3 and LC-8 judge the order of the run's own first-parent commits: a branch a merge brought in adds none.
LC-8 judges the cleanup traps under the records folder and in the shell scripts the run's own commits touched (after the base, else the reflog's).

Each line reads `LC-n <name> PASS|FAIL|NA: <measured value>`, the last `LIFECYCLE-CHECK PASS|FAIL ... pass=N na=N fail=N`.
The exit code is 0 when no check failed, 1 when one did, 2 when the directory is no git repository. The script writes nothing; it runs git, and
runs the repository's own scripts/dox_lint.py when the root AGENTS.md names it under "## Verification", and the pack's own copy when the repository has none:
`DOX-LINT PASS|FAIL|NA ...`, in no check.

The checks judge the whole history unless `--base REF` or a line "Base commit: <hash>" in .ham/lifecycle/GOAL.md names where your work started.

Usage: lifecycle_check.py [--repo DIR] [--base REF] [--flow auto|quick|full]      (default repo: the current directory; default flow: auto)

`--structure` needs no records and no git: it checks that the pack is installed in DIR and prints `ST-1 contract`, `ST-2 skills` and `ST-3 script` lines, then
`LIFECYCLE-STRUCTURE PASS|FAIL ... pass=N fail=N` (exit 2 when DIR is not a directory). It is not the self-check: a PASS says the files are present, inside DIR and
well formed, not that they are the current version.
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

DEFAULT_BASE = ".ham"
# The records folder of the runs made before the rename (choose_base); support ends with release 6.00.
EARLIER_BASE = ".cah"  # COMPAT-CAH-DATA
STATE_FILES, STATE_DIRS = ("records", "test-command"), ("lifecycle", "research", "context")
RECORDS = DEFAULT_BASE + "/lifecycle"
GOAL, LOG = RECORDS + "/GOAL.md", RECORDS + "/LOG.md"
LOCATOR_NAME, LOCATOR_MAX, FOLDER_BYTES_MAX = "records", 4096, 100
ITEM_MAX, FOLDER_MAX = 256 * 1024, 2 * 1024 * 1024
GOAL_LABELS = ["SPECIFIC", "MEASURABLE", "ACHIEVABLE", "TIME-BOUND", "VERIFY"]
CODE_EXT = {".py", ".rs", ".go", ".java", ".kt", ".scala", ".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".rb", ".php", ".c", ".cc",
            ".cpp", ".h", ".hpp", ".cs", ".swift", ".sh", ".sql", ".lua", ".dart", ".ex", ".exs", ".clj"}
TEST_DIRS = {"tests", "test", "__tests__", "spec", "specs", "e2e", "fixtures", "testdata"}
TEST_SUFFIX = ("_test.py", "_test.go", "_test.rs", "_test.js", "_test.ts", "_spec.rb", "_spec.js", "_spec.ts")
SCRIPT_EXT, SCRIPT_TEST_PREFIX = (".sh", ".bash", ".py"), ("test-", "check-", "check_", "verify-", "verify_")
# The names of a script that runs the tests (`scripts/test.sh`, `run-tests.py`).
SCRIPT_TEST_STEMS = ("test", "tests", "check", "verify", "run-tests", "run_tests")
SKIP = re.compile(r"@pytest\.mark\.(?:skip|xfail)|pytest\.(?:skip|xfail)\(|unittest\.skip|@skip\b|\bxfail\b|\.only\(|\bxit\(|\bxdescribe\(|"
                  r"\b(?:it|test|describe)\.skip\b|@Ignore\b|@Disabled\b|\bt\.Skip(?:Now)?\(|#\[ignore\]|\bskipTest\(")
SHELL_EXT, QUOTED = (".sh", ".bash", ".zsh", ".ksh", ".fish"), re.compile(r"([\"'`])(?:\\.|(?!\1)[^\\])*\1")
NOT_RUN_CALL = re.compile(r"""(?:\bskipTest|pytest\.skip|\bt\.Skip)\(\s*(?:(?:reason|msg)\s*=\s*)?[A-Za-z]*["'`]NOT RUN:""")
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
# A connection URL may show where the password goes (<pw>, ${PASSWORD}, %s, ****).
PLACEHOLDER = re.compile(r"^(?:<[^<>\s]+>|\$\{[A-Za-z_][A-Za-z0-9_]*\}|\$[A-Za-z_][A-Za-z0-9_]*|\{\{[^{}\s]*\}\}|\{[A-Za-z_][A-Za-z0-9_]*\}|%\([A-Za-z_][A-Za-z0-9_]*\)s|%s|\*+)$")
COUNT = r"(?:\d+|unknown)"
RUN = re.compile(r"^RUN \| (?P<cmd>\S.*?) \| exit (?P<code>-?\d+) \| pass (?P<passed>%s) fail (?P<failed>%s) \|(?P<note>.*)$" % (COUNT, COUNT))
NOT_RUN = re.compile(r"^NOT RUN \| (?P<what>\S.*?) \| (?P<why>\S.*)$")
DATE = re.compile(r"\d{4}-\d{2}-\d{2}")
EVIDENCE = re.compile(r"(?i)\b(?:tests?|pass(?:ed|es|ing)?|exit|checks?)\b")
# A goal card that says to write no AGENTS.md: "do not write", "asked for no", "without", or a "no" that begins a sentence, clause, quotation or list item. "DOX off",
# "no docs" and "has no AGENTS.md yet" are none. No repeated group holds a run of whitespace: the pinned semgrep rule regex_dos flags that shape.
NO_AGENTS_MD = re.compile(r"(?mi)(?:\b(?:do not|don't|never)\s+(?:write|create|add|make|generate|include)"
                          r"|\b(?:write|create|add|make|generate|include|requested|asked for|wants?)\s+no"
                          r"|\bwithout"
                          r"|(?:^|[.;:!?\n(\"'`*-])\s*no)"
                          r"\s(?:\s|\b(?:a|an|any|the|root)\b)*agents\.md\b")
CONTRACT_TITLE = "# Development lifecycle"
# A goal check that limits the changed paths (issue 1442): a git diff whose command and text have a known form.
SPAN, PATH_LIMIT = re.compile(r"`[^`\n]{1,999}`"), re.compile(r"\bgit\b.*\bdiff\b.*--(?:name-(?:only|status)|stat)\b")
LIMIT = re.compile(r"`git(?: --no-pager)?(?: -C ([\w./-]{1,99}))? diff ([^`|]*?)(?: [|] grep -(?:v|vE|Ev|E -v|v -E) ([^ `]+?))?(?: [|] (?:sort|wc -l))?`$")
OPTIONS = ("--name-only", "--name-status", "--stat", "--no-renames")
REVISION = re.compile(r"(?:([0-9a-f]{3,40})|[$]BASE|[$][{]BASE[}]|<base>|origin/\w+)(?:[.][.][.]?(?:HEAD)?)?$")
SPEC, START = re.compile(r":(?:!|\^|[(]exclude[)])([\w./*-]+)$"), re.compile(r"\^[\w./-]+[$]?$")
NEW_ITEM = re.compile(r"[*-] |\d+[.)] |[*]*[A-Z][A-Z-]+[*]*:")
SAID = re.compile(r"(->|:)? ?(?:(?:lists|returns|shows|prints|names|gives|is) )?(.*)$")
NOTHING = re.compile(r"(?:nothing|empty|0|no (?:output|lines?|paths?|files?))$")
ONLY = re.compile(r"(?:no [\w./*, -]+ and )?(?:only|exactly|(?:nothing|none|no (?:paths?|files?)) outside) (?:the )?(.+)$")
PATH = re.compile(r"(?:[\w./*-]*(?:[/*]|[\w*-][.][A-Za-z]\w*)|[.]\w+)$")
# A sentence that allows a root file (issue 1518): it names one, or permits something for FILES or OTHERS that is no plain USE of the PRODUCT.
DOCS = re.compile(r"(?i)(?:^|[^\w/.-])(?:docs?|documents?|documentation|agents(?:/readme)?|readmes?(?:/agents)?|markdown|instructions|dox)(?:[^\w/.-]|$)")
FILES = re.compile(r"(?i)\b(?:files?|paths?|changes|root|repository|elsewhere)\b")
OTHERS = re.compile(r"(?i)\b(?:level|rest|other|whatever|any(?:thing|where)|everything)\b")
PERMIT = re.compile(r"(?i)\b(?:may|might|can|could|should|will|allowed|permitted|free|fine|fair|welcome|ok(?:ay)?|acceptable|in scope|scope is|edit any|update)\b")
CHANGE = re.compile(r"(?i)\b(?:(?:re)?(?:chang|writ|creat|plac|generat)|overwrit|updat|modif|renam|revis|remov|delet|tidy|tidied|gain|get|adjust|adapt|alter|amend|refactor|reformat|extend|shorten|improv|patch|merg|grow|commit|tweak|swap|affect|differ|sync|rework|restructur|reorgani|simplif|expand|includ|elsewhere|top[ -]level|lines?\b|(?:and|or|then|so|to|with|by|as|if|when|while|before|after|until|that|which|for \w+ing)\b|insert|append|convert|migrat|(?:in|at|to) (?:other |the )?(?:files?|root)\b"
                    r"|(?:edit|add|touch|fix|correct|clean|drop|join|put)(?:s|ed|ing)?\b|mov(?:e|es|ed|ing)\b|needs?\b|work (?:any|else)where|up to date|in the diff|(?:allowed|permitted|free|fine|fair|welcome|ok(?:ay)?|acceptable|in scope|scope is)\b)")
USE = re.compile(r"(?i)\b(?:may|might|can|could|should|will)(?: (?:also|still|only|always|not))?(?: be)? (?:read|open(?:ed)?|see|seen|view|show|shown|list|listed|return|returned|load|loaded|find|found|print|printed|display|displayed|serve|served|browse|search|select|download|upload|pass|work offline|(?:run|start) from)\b")
PRODUCT = re.compile(r"(?i)\b(?:other (?:settings?|options?|preferences?|values?|users?)|rest of (?:the|their|his|her|my) (?:settings?|options?|preferences?|values?|users?)|(?:log|debug|access|zoom|stock) levels?|rest(?:ful)? (?:api|call|client|endpoint|request|route|server|service)s?)\b")
BAN = re.compile(r"(?i)\b(?:(?:do|must|may) not|never) (?:change|touch|edit|write|add)|\bno (?:files?|docs?)\b")
TURN = re.compile(r"(?i)\b(?:but|except|unless|without|before|after|until|if|when|off|yet|only|alone|later|in (?:place|an?))\b")
ROOT_FILES = ["AGENTS.md", "README.md"]
SEED_SUBJECT, SEED_FILES = "harness: DOX starter", {"AGENTS.md", "THIRD-PARTY-NOTICES.md"}
# A fence line of a fenced code block (issue 1447).
FENCE = re.compile(r"^[ \t]*(`{3,}|~{3,})(.*)$")
STEP_NAMES = ["Goal card", "Research", "Context", "Test first", "Build and test", "Loop", "Deliver", "Self-check"]
SKILL_NAMES = ["research", "context", "tdd", "build-test", "loop", "delivery", "check"]
SKILL_DIR, SCRIPT_REL = ".agents/skills", ".agents/skills/lifecycle-check/scripts/lifecycle_check.py"
DOX_LINT_NAME = "scripts/dox_lint.py"  # issue 578: the docs gate the hard DOX starter names
SKILL_LINES_MAX, DESCRIPTION_MAX = 60, 1024


def locator_folder(value: str) -> tuple:
    """(folder, "") for a value that names a plain folder of the repository, else ("", why not)."""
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
    """(kind, value) of the text of `.ham/records`: ("default", ""), ("off", ""), ("moved", folder) or ("invalid", why). The first line that is not blank
    and starts with no `#` is the value."""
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
    """Whether `folder`, a real directory, holds a regular file of STATE_FILES or one below a folder of STATE_DIRS; no link counts."""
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
    """The one of `.ham` and the earlier folder that holds state; `.ham` if neither; both: RecordsFolderError."""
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
    """Where the records are: the base folder, the folder `<base>/records` names, or nowhere (`off`)."""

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


class Commit:
    def __init__(self, sha: str, subject: str) -> None:
        self.sha, self.subject, self.files = sha, subject, []

    def paths(self) -> list:
        return [p for _, p in self.files]


def git(root: Path, *args: str) -> tuple:
    done = subprocess.run(["git", "-C", str(root), "-c", "core.quotepath=false", *args], capture_output=True, text=True,  # nosec B603: argument list, no shell; B607: git on PATH
                          encoding="utf-8", errors="replace")
    return done.returncode, done.stdout


def is_test(path: str) -> bool:
    parts = path.split("/")
    name = parts[-1]
    low = name.lower()
    # A file named AGENTS.md is a document about its folder, also in tests/: its words xfail and assert are prose.
    if low == "agents.md":
        return False
    script_test = low.endswith(SCRIPT_EXT) and (low.startswith(SCRIPT_TEST_PREFIX) or low.rsplit(".", 1)[0] in SCRIPT_TEST_STEMS)
    return (any(p.lower() in TEST_DIRS for p in parts[:-1]) or low.startswith("test_") or low.endswith(TEST_SUFFIX) or ".test." in low
            or ".spec." in low or low == "conftest.py" or script_test or re.search(r"(?:Tests?|IT)\.(?:java|kt|scala)$", name) is not None)


def fixture_data(path: str) -> bool:
    """A file below a fixtures or testdata folder that is no test by its own name: its skip words are data."""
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
    """The full ids of the run's own commits: `git rev-list --first-parent HEAD ^<base>` (no base: the whole chain); None when git fails."""
    code, out = git(root, "rev-list", "--first-parent", "HEAD", *(["^" + base] if base else []))
    return set(out.split()) if code == 0 else None


def own_commits(commits: list) -> list:
    """The commits of the slice that are the run's own (OWN); all of them when OWN is None."""
    return list(commits) if OWN is None else [c for c in commits if c.sha in OWN]


def named_base(root: Path, option: str) -> tuple:
    """(base commit or "", error text): --base, else the `Base commit: <hash>` of the goal card."""
    where = "--base"
    base = option
    if not base:
        m = re.search(r"(?mi)\bbase commit:\s*`?([0-9a-f]{7,40})\b", read(root, LAYOUT.goal))
        base, where = (m.group(1), LAYOUT.goal) if m else ("", "")
    if base and git(root, "rev-parse", "--verify", "--quiet", base + "^{commit}")[0] != 0:
        return "", "%s names %s, which is not a commit of %s" % (where, base, root)
    return base, ""


def reflog_base(root: Path) -> str:
    """The parent of the oldest commit entry in the reflog of HEAD; "-" for the root commit; "" for none."""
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
    """The text with every line of a fenced code block left empty (issue 1447). Fences open and close as in CommonMark, at any indentation; an
    unclosed one runs to the end."""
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


ORDER_CHARS = 320  # LC-8 folds one cleanup trap with its count and the note of a missed order
MISSED = "a missed order is named in your last message and is no blocker and no failed check"  # the words of the contract and the skills
EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"  # git's id of a tree with no file


def short(text: str, limit: int = 240) -> str:
    text = " ".join(text.split())
    return text if len(text) <= limit else text[: limit - 3] + "..."


def verdict(problems: list, ok: str, limit: int = 240) -> tuple:
    return ("FAIL", short("; ".join(problems), limit)) if problems else ("PASS", ok)


# ---- the checks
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
        headings = unfenced(text)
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
    own = own_commits(commits)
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
        note = "note: code was committed (%s) before the first test-only commit (%s); %s" % (own[code_at].sha[:7], own[tests_only[0]].sha[:7], MISSED)
        return verdict(problems + [note] * bool(problems), "%d red record(s); %d mixed commit(s); %s" % (len(records), mixed, note))
    return verdict(problems, "%d red record(s); test-only commit %s before first code commit %s; %d mixed commit(s)" % (
        len(records), own[tests_only[0]].sha[:7] if tests_only else "-", own[code_at].sha[:7], mixed))


def reports_not_run(line: str, before) -> bool:
    """An added skip line of NOT RUN calls only, right after the added line `before` (or None), which finds the tool missing."""
    return bool(NOT_RUN_CALL.search(line) and not SKIP.search(NOT_RUN_CALL.sub(" ", line)) and before
                and TOOL_LOOKUP.search(before) and TOOL_MISSING.search(before))


def test_changes(root: Path, start: int = 0, facts: dict = None, source=("log", "--topo-order", "--reverse", "-p", "--format=@@@%H%x09%s")) -> tuple:
    """(deleted test files, skip markers added, assertion count after each commit, test lines seen), from `git log -p` or `source`. Fills `facts`:
    "not_run", skip calls that say NOT RUN; "own", after each commit the assertions the run removed that it had added to the same file; "cut": files that lost a line.
    A test file the run added and kept cancels one deleted test of the same file name."""
    proc = subprocess.Popen(["git", "-C", str(root), "-c", "core.quotepath=false", *source, "-U0", "--no-color",  # nosec B603: argument list, no shell; B607: git on PATH
                             "--no-ext-diff", "--no-renames"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    deleted, skipped, totals, not_run, own, cut = [], [], [], [], [], set()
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
            if line[0] == "-":
                cut.add(path)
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
    back = {path for path, _ in deleted}.intersection(born)  # deleted and there again
    deleted = [d for d in deleted if d[0] not in back]
    names = {}  # file name -> the deletions the run's additions still cancel
    for kept in set(born) - back:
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
        facts.update(not_run=not_run, own=own, cut=cut)
    return gone_tests, skipped, totals, seen_test


def check_tests_kept(root: Path, commits: list, start: int = 0, base: str = "") -> tuple:
    facts = {"not_run": [], "own": []}
    deleted, skipped, totals, seen = test_changes(root, start, facts)
    if not seen and not deleted:
        return "NA", "no test file in the history"
    problems, note = [], []
    if skipped:  # a note once the diff from the base shows no added skip and no line gone
        end = {}
        left = test_changes(root, -1, end, ("diff", base or NAMED[0] or EMPTY_TREE, "HEAD"))[1]
        if end and not left and not any(s.rsplit(" (", 1)[0] in end["cut"] for s in skipped):
            note, skipped = ["note: skip or xfail added and taken out again: %s" % ", ".join(skipped[:3])], []
    if deleted:
        problems.append("test file deleted: %s" % ", ".join(deleted[:3]))
    if skipped:
        problems.append("skip or xfail added: %s" % ", ".join(skipped[:3]))
    window = totals[max(start - 1, 0):]  # the level at the base, then each commit of the run
    kept = [t + o for t, o in zip(window, facts["own"][start - 1:])] if start else window
    level = ""
    if start and window and window[-1] < window[0]:
        problems.append("assertions fell from %d at the base to %d" % (window[0], window[-1]))
    elif window and window[-1] < max(window):
        if kept[-1] < max(kept):
            problems.append("assertions fell from %d to %d" % (max(window), window[-1]))
        level = " (%d at the base, peak %d)" % (window[0], max(window))
    ok = "%d assertion(s) now%s; no test file deleted; no skip %s" % (totals[-1] if totals else 0, level, "left" if note else "added")
    if facts["not_run"]:
        ok += "; %d skip call(s) report NOT RUN: %s" % (len(facts["not_run"]), ", ".join(facts["not_run"][:3]))
    return verdict(problems + note * bool(problems), "; ".join([ok] + note))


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


# The scripts of this skill. A RUN row that runs only these is no test run.
CHECK_SCRIPTS = ("lifecycle_check.py", "scanner_kit.py")


def runs_a_check_script(step: str) -> bool:
    """Whether a word of the step is a script of CHECK_SCRIPTS or a path to one."""
    return any(w.strip("'\"").rsplit("/", 1)[-1] in CHECK_SCRIPTS for w in re.split(r"[ \t]", step) if w)


BASE_NOUNS = ("commit", "worktree", "worktrees", "checkout", "tree", "copy")


def names_base_part(words: list) -> bool:
    """Whether one part of a note places the run at the base commit (`at base`, `in the base worktree`, `BASE`)."""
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
    """Whether a note places the run at the base commit; one that also names the head does not."""
    if any(w.lower() == "head" for w in re.split(r"[^A-Za-z0-9_]+", note)):
        return False
    return any(names_base_part([w for w in re.split(r"[^A-Za-z0-9_]+", part) if w]) for part in re.split(r"[();,:#]", note))


def at_base(command: str) -> bool:
    """Whether a note at the end of the command column, as (at BASE), places the run at the base commit."""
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
    """Whether a RUN row with this command is a test run of this checkout: not at the base commit, and not only this script or the scanner kit."""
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
    """Whether the note of a RUN row says PASS for itself, not after a negation and with no upper-case FAIL word, as `NEW-FAILURES PASS`."""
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


def uncommitted(root: Path) -> tuple:
    """(the paths of `git status`, the old names of its renames and copies)."""
    code, out = git(root, "status", "--porcelain", "-z", "-uall")
    paths, olds, old = set(), set(), False
    for entry in out.split("\0") if code == 0 else []:
        if old:
            olds.add(entry)
            old = False
        elif len(entry) > 3:
            paths.add(entry[3:])
            old = entry[0] in "RC" or entry[1] in "RC"
    return paths, olds


def agents_md_written(root: Path, commits: list) -> list:
    """The AGENTS.md files (any case, any folder) still there that the run's commits touched or that are uncommitted."""
    paths = {p for c in commits for p in c.paths()} | uncommitted(root)[0]
    return sorted(p for p in paths if p.split("/")[-1].lower() == "agents.md" and (root / p).is_file())


def own_root(agents: str) -> bool:
    """Your own root: no starter, no contract."""
    t = agents.lstrip("\ufeff")
    lines = t.split("\n")
    return t.strip() > "" and lines[0].rstrip() != CONTRACT_TITLE and "# DOX framework" not in [ln.rstrip() for ln in lines]


def limits_paths(card: str) -> bool:
    """Whether the card holds a check that can limit the changed paths."""
    return any(PATH_LIMIT.search(span) for span in SPAN.findall(card))


def made_here(root: Path) -> list:
    """The commits the reflog saw made here, a set per branch, newest first; no first or starter commit."""
    log = re.split(r"(?m)^\w+ checkout: ", git(root, "log", "-g", "--format=%H %gs", "HEAD", "--")[1])
    return [set(re.findall(r"(?m)^(\w+) (?:commit|cherry-pick|revert)\b(?! [(]initial|: %s$)" % SEED_SUBJECT, part)) for part in log]


def left_changed(root: Path, name: str) -> bool:
    """Whether an uncommitted change or the head leaves the file other than at the base, and other than before a starter commit at the base."""
    bases = [NAMED[0] or EMPTY_TREE]
    if git(root, "log", "-1", "--format=%s", bases[0])[1].strip() == SEED_SUBJECT:
        bases.append(bases[0] + "^")
    return any(name in paths for paths in uncommitted(root)) or all(git(root, "diff", "--quiet", b, "HEAD", "--", name)[0] for b in bases)


def root_touched(root: Path, commits: list, name: str) -> bool:
    """Whether the run left the file changed, before the base its card names too."""
    seed = [c for c in commits[:1] if c.subject == SEED_SUBJECT and SEED_FILES.issuperset(c.paths())]
    ran = {c.sha for c in commits if c not in seed}.union(*made_here(root) if NAMED[1] != "--base" else [])
    log = git(root, "log", "-c", "--full-history", "--name-only", "--format=%x00%H", "HEAD", "--", name)[1].split("\0")
    hits = {e.split()[0] for e in log if e.split()[1:]} & ran
    return any(name in paths for paths in uncommitted(root)) or bool(hits) and (left_changed(root, name) or not hits <= {c.sha for c in commits})


def admits(path: str, name: str) -> bool:
    """Whether a path or glob takes in the root file, in any case; `.md` reads as `*.md`."""
    p = (path[2:] if path.startswith("./") else path).lstrip("/").lower().replace("**/", "")
    p = re.sub(r"[*]+", "*", "*" + p if p[:1] == "." and "/" not in p else p)
    return p in ("", "*.") or re.fullmatch(".*".join(map(re.escape, p.split("*"))), name.lower()) is not None


def listed(text: str) -> list:
    """The paths of a list, or [] when a word is no path."""
    words = [w for w in text.replace(",", " ").split() if w not in ("and", "or")]
    while words[1:] and words[0] in ("the", "paths", "files", "under", "in", "below"):
        words = words[1:]
    words = words[:-1] if words[1:] and words[-1] in ("paths", "files") else words
    return words if all(PATH.match(w) and w.strip("./") for w in words) else []


def card_items(card: str) -> list:
    """The checks, labelled lines and paragraphs of the card, each on one line."""
    items = [""]
    for line in card.split("\n"):
        line = " ".join(line.split())
        if not line or NEW_ITEM.match(line):
            items.append("")
        items[-1] += line + " "
    return items


def scope(items: list) -> list:
    """The paths of the one scope sentence of the ACHIEVABLE line."""
    said = [s.strip() for i in items if i.startswith("ACHIEVABLE:") for s in i[11:].split(". ")]
    found = [s[len(lead):] for s in said for lead in ("In scope: ", "Scope: ", "Scope is ") if s.startswith(lead)]
    return listed(found[0]) if len(found) == 1 else []


def limit_paths(span: str, after: str, items: list, run: list, root):
    """The paths a limit allows; [] when unread; None when it is no limit of the run."""
    m = LIMIT.match(span)
    if not m:
        return None if span.startswith(("`cd ", "`(cd ")) else []
    folder, args, grep = m.groups("")
    before, _, specs = args.replace('"', "").partition(" -- ")
    if folder[:1] == "/" or ".." in folder.split("/") or root and (root / folder).is_dir() and git(root / folder, "rev-parse", "--show-toplevel")[1].strip() != str(root):
        return None
    revisions = [w for w in before.split() if w not in OPTIONS] or ["HEAD"]
    start = REVISION.match(revisions[0])
    specs = [w.strip("'") for w in specs.split() if w != "."]
    if revisions[0][:4] == "HEAD" or start and start.group(1) and any(sha.startswith(start.group(1)) for sha in run) or any(w[:1] != ":" for w in specs):
        return None
    globs = [found.group(1) for found in map(SPEC.match, specs) if found]
    if not start or revisions[1:] not in ([], ["HEAD"]) or len(globs) < len(specs) or specs and folder or grep and "--name-only" not in span:
        return []
    if grep:
        text = grep.strip("'\"").replace("\\.", ".")
        group, _, rest = text[2:].partition(")")
        starts = ["^" + s + rest for s in group.split("|")] if text[:2] == "^(" else text.split("|")
        if not all(START.match(s) for s in starts):
            return []
        globs += [s.strip("^$").replace(".", "*") + "*" for s in starts]
    arrow, rest = SAID.match(after.replace("`", "").strip().rstrip(".")).groups()
    if globs:
        return globs if NOTHING.match(rest) else []
    only = ONLY.match(rest)
    if only:
        return scope(items) if only.group(1) == "paths ACHIEVABLE allows" else listed(only.group(1))
    if rest.endswith(" only"):
        return listed(rest[:-5])
    return None if "--name-" not in span else listed(rest) if arrow else []


def allows(item: str, name: str) -> bool:
    """Whether a sentence names the root file or allows it."""
    if item.count("`") % 2 == 0:
        item = SPAN.sub(lambda m: m.group() if " " not in m.group() or ". " in m.group() or name in m.group() else " ", item)
    for s in item.split(". "):
        head, _, barred = s.partition("Must not change:")
        s = s if TURN.search(barred) or PERMIT.search(barred) else head + " ".join(re.split("[;:]", barred)[1:])
        if re.search(r"(?i)(?:^|[^a-z0-9/]|(?:^|[^\w-]|[.]md)/)" + re.escape(name), s):
            return True
        may, turn, change = PERMIT.search(s), TURN.search(s), CHANGE.search(s)
        use = None if change else USE.search(s)  # a plain use: nothing but its object follows
        use = None if use and set(s[use.end():]) & set(",;:(") else use
        free = PERMIT.search(s[:use.start()] if use else s)
        for part in re.split("[,;:]| and ", s):
            said = PRODUCT.sub(" ", part.split(use.group())[0] if use else part)
            words = [w.strip("`'\"()") for w in part.split()]
            if (DOCS.search(part) or may and FILES.search(said) or free and OTHERS.search(said) or any(w[1:] and "*" in w and admits(w, name) for w in words)) and (turn or not BAN.search(part)):
                return True
    return False


def limit_leaves_out(card: str, name: str, run=(), root=None) -> bool:
    """Whether each path limit of the card leaves the root file out, and no other sentence allows it."""
    items, limits = card_items(card), []
    for item in items:
        own = []
        for m in (m for m in SPAN.finditer(item) if limits_paths(m.group())):
            lead = re.match(r"(?:[*-] )?(?:\d+[.)] )?(?:Run )?$", item[:m.start()])
            own.append(limit_paths(m.group(), item[m.end():], items, run, root) if lead else [])
        own = [paths for paths in own if paths is not None]
        if not own and allows(item, name) or any(len(code) > 999 for code in item.split("`")[1::2]):
            return False
        limits += own
    return bool(limits) and all(paths and not any(admits(p, name) for p in paths) for paths in limits)


def own_card(root: Path, commits: list) -> str:
    """The goal card this run wrote, else "": uncommitted, or in a commit after --base, else one made here."""
    made = made_here(root)[0] if NAMED[1] != "--base" else OWN
    own = LAYOUT.goal in uncommitted(root)[0] or any(LAYOUT.goal in c.paths() for c in commits if c.sha in (made or ()))
    return read(root, LAYOUT.goal) if own else ""


def commit_problems(last: tuple, commits: list) -> list:
    if last[0] != 0 or not commits:
        return ["no commit"]
    subject, _, body = last[1].strip().partition("\n")
    problems = ["the last commit subject is %d characters, over 72" % len(subject)] if len(subject) > 72 else []
    if not body.strip():
        problems.append("the last commit has no body (what, why, evidence)")
    elif not EVIDENCE.search(body):
        problems.append("the last commit body names no test evidence")
    return problems


def check_delivery(root: Path, commits: list, start: int = 0) -> tuple:
    problems = []
    agents, readme = read(root, "AGENTS.md"), read(root, "README.md")
    card = "" if LAYOUT.off else read(root, LAYOUT.goal)
    banned = bans_agents_md(card)
    own = not banned and own_root(agents)
    changed = [p for p in agents_md_written(root, commits) if banned or own and p == "AGENTS.md"]
    written = [p for p in changed if left_changed(root, p)]
    back = ["note: changed and put back: %s" % ", ".join([p for p in changed if p not in written][:3])] * (len(written) < len(changed))
    own = own and not written
    asked = {}  # root file -> what LC-7 would ask of it
    if banned:
        if written:
            problems.append("the goal card says to write no AGENTS.md, and the run wrote %s" % ", ".join(written[:3]))
    elif not agents:
        asked["AGENTS.md"] = "no root AGENTS.md"
    elif not (own or re.search(r"(?i)\bbuild\b", agents) and re.search(r"(?i)\btests?\b", agents) and len(re.findall(r"`[^`\n]+`|```", agents)) >= 2):
        asked["AGENTS.md"] = "AGENTS.md does not give a build command and a test command"
    if not readme:
        asked["README.md"] = "no README.md"
    elif not (re.search(r"(?i)\brun\b", readme) and re.search(r"`[^`\n]+`|```", readme)):
        asked["README.md"] = "README.md gives no run command"
    limit = own_card(root, commits) if asked and not LAYOUT.off else ""
    left = [n for n in asked if limit_leaves_out(limit, n, [c.sha for c in commits], root) and not root_touched(root, commits, n)]
    problems += [asked[n] for n in asked if n not in left]
    # The harness's own last commit `harness: turn N` is not the model's delivery commit.
    problems += commit_problems(last_message(root), commits)
    ok = (("no AGENTS.md written, as the goal card says; " if banned else "your own AGENTS.md, unchanged by the run (no build or test command asked); "
           if own else "AGENTS.md with build and test, ") + "README.md with run, last commit with subject and body")
    ok, problems = "; ".join([ok] + back), problems + back * bool(problems)
    if left:
        note = "note: %s left as %s, outside the goal card's path limit: %s" % (
            " and ".join(left), "they are" if len(left) > 1 else "it is", "; ".join(asked[n] for n in left))
        for name, part in (("AGENTS.md", "AGENTS.md with build and test, "), ("README.md", "README.md with run, ")):
            ok = ok.replace(part, "") if name in left else ok
        ok, problems = short(ok + "; " + note), problems + [note] * bool(problems)
    return verdict(problems, ok)


def holds_secret(name: str, rx, text: str) -> bool:
    """Whether the text holds a secret of this shape; a placeholder is none."""
    for found in rx.finditer(text):
        if name == "url-with-password" and PLACEHOLDER.match(found.group("pw")):
            continue
        return True
    return False


def secret_hits(root: Path) -> list:
    """The secret scan's hits in the root files, docs/ and the three record folders."""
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


# Issue 1476: a cleanup trap removes exactly a temp folder the script made and checked. A failed `mktemp -d` prints nothing, so `"$(mktemp -d)/name"`
# becomes `/name`, and a trap that removes its parent removes `/`.
SHELLS = ("sh", "bash", "dash", "ksh", "zsh")
DECLARE = ("local", "export", "readonly", "declare")


def is_shell_script(rel: str, text: str) -> bool:
    """A name ending .sh or .bash, or a first line `#!` that names one of SHELLS."""
    if rel.lower().endswith((".sh", ".bash")):
        return True
    first = text.split("\n", 1)[0]
    if not first.startswith("#!"):
        return False
    words = first[2:].split()
    names = [w.rsplit("/", 1)[-1] for w in words[:2]]
    return bool(names) and (names[0] in SHELLS or names[0] == "env" and len(names) > 1 and names[1] in SHELLS)


def shell_words(text: str) -> list:
    """The words of one command line, split at blanks outside quotes, `$( )` and backquotes; `;`, `&` and `|` are words of their own."""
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
    """The index after the one unit at i: a quoted string, `$( )`, a backquoted part, an escape or one character."""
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
    """The action of a trap without its outer quotes, `\\"` and `\\\\` read as the shell reads them."""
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
    """(whether the word is a redirection, whether its file is the next word)."""
    body = word.lstrip("0123456789")
    for op in ("&>>", "&>", ">>", ">&", "<&", ">", "<"):
        if body.startswith(op):
            return True, body == op
    return False, False


def removals(command: str) -> list:
    """The target words of each recursive `rm` in a command."""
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
    """The names a line assigns: a name right before `=` or `+=` (not `==`) where a word starts."""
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
    """Whether an assigned value is one `mktemp -d` command substitution, quoted or not."""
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
    """Whether `set -e` or `set -o errexit` holds at line n: set on an earlier line and not unset."""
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
    """Whether the assignment at words[k] of line n is `if ! X=...; then` with an `exit` in the then part."""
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
    """The first line after n that tests `"$X"` with -d or -n, then `|| exit`; 0 for none."""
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
    """name -> the line from which a failed `mktemp -d` stops the script, for each name assigned once, by a plain assignment of one `mktemp -d`;
    with `local`, `export`, `readonly` or `declare` on the line only a later test counts."""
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
    """name -> the line numbers of its body, for each `name() {` or `function name` of the file."""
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
    """Why a target of a cleanup trap set on `trap_line` can remove more than a checked temp folder; "" when it is exactly one."""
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
    """The findings of one shell script: one per target of a recursive `rm` in a trap's action."""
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
    """Issue 1476: the findings of the cleanup traps in the shell scripts among `paths` (at most 1 MiB, no link)."""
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
    """The commits a cleanup trap is judged in: the run's own after the named base, else the reflog's; None when there is neither."""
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
    """(problems, note) of the cleanup traps: one finding and "and N more" (issue 1476), and the note when there is no base."""
    own = own_script_commits(root, commits)
    hits = cleanup_trap_hits(root, run_scripts(root, own or []))
    found = [hits[0] + (" and %d more" % (len(hits) - 1) if len(hits) > 1 else "")] if hits else []
    return found, (NO_RUN_BASE if own is None else "")


def run_scripts(root: Path, commits: list) -> list:
    """The files a cleanup trap is judged in: those under the records folders, and every path the commits touched."""
    paths = {p for c in commits for p in c.paths()}
    for folder in {LAYOUT.base} | ({LAYOUT.folder} if LAYOUT.kind == "moved" else set()):
        top = root / folder
        if top.is_dir() and not top.is_symlink():
            paths |= {p.relative_to(root).as_posix() for p in sorted(top.rglob("*")) if p.is_file()}
    return sorted(paths)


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
    problems += traps
    if notes and notes[0] > code_at:
        late = "note: the first code commit (%s) comes before the first research or context commit (%s); %s" % (commits[code_at].sha[:7], commits[notes[0]].sha[:7], MISSED)
        return verdict(problems + [late] * bool(problems), "records hold no secret-shaped string; " + late + tail, ORDER_CHARS)
    return verdict(problems, "research or context first (%s), then code (%s); records hold no secret-shaped string" % (
        commits[notes[0]].sha[:7] if notes else "-", commits[code_at].sha[:7]) + tail, ORDER_CHARS)


# ---- the structure mode (the pack as installed, no records)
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
    """The `key: value` lines between an opening `---` line and the next one."""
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
    """ST-2: each of the seven skills has a SKILL.md with its name, a description and at most 60 lines."""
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
OWN = None  # the ids main() read with first_parent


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
    status, value = check_tests_kept(root, commits, start, base)
    return status, "%s (since %s, from %s)" % (value, base[:7], src)


def check_delivery_quick(root: Path, commits: list, start: int = 0) -> tuple:
    """LC-7 on the quick path (Q4, Q5)."""
    problems = [] if any(read(root, n) for n in ROOT_FILES) else ["no root AGENTS.md or README.md"]
    code, message = last_message(root)
    problems += commit_problems((code, without_flow_line(message)), commits)
    return verdict(problems, "AGENTS.md or README.md, last commit with subject and body (the quick path)")


def check_order_quick(root: Path, commits: list, start: int = 0) -> tuple:
    traps, note = trap_problems(root, commits)
    problems = ["secret-shaped string in %s" % h for h in secret_hits(root)[:3]] + traps
    return ("FAIL", short("; ".join(problems), ORDER_CHARS)) if problems else ("NA", QUICK_NA + "; no secret-shaped string in AGENTS.md, README.md or docs/" + ("; " + note if note else ""))


QUICK = {"LC-1": check_quick_na, "LC-2": check_quick_na, "LC-3": check_quick_na, "LC-4": check_tests_kept_quick, "LC-5": check_quick_na, "LC-6": check_quick_na,
         "LC-7": check_delivery_quick, "LC-8": check_order_quick}


def dox_lint_line(root: Path) -> str:
    """Issue 578: the result of the DOX lint when the root names it under Verification, else ""."""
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
    # No abbreviations: the harness knows only the whole word `--structure` in the tool log.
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
