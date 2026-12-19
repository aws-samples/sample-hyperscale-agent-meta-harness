#!/usr/bin/env python3
"""dox_lint.py: check the DOX tree of AGENTS.md files of this project (https://github.com/agent0ai/dox).

The lifecycle pack ships this file with its delivery skill (references/dox_lint.py) for the client setting `run.dox = hard`: the root
AGENTS.md then names it under Verification, and a copy at scripts/dox_lint.py is the project's own docs gate. Rules:

  1. The root AGENTS.md exists, holds the line "# DOX framework" and a "## Child DOX Index" heading.
  2. Every top-level folder that holds a file has an AGENTS.md, and so does every folder with a package manifest (package.json,
     pyproject.toml, setup.py, go.mod, pom.xml, Cargo.toml, build.gradle, build.gradle.kts), except a folder at or below a folder named
     fixtures, whose manifests are test data.
  3. Every child AGENTS.md is listed, by its whole path, in the Child DOX Index of its nearest parent AGENTS.md (relative to that doc or
     from the root; a leading ./ and a Markdown link count, a longer path that ends with it does not). A path part of an entry is any run of
     characters but space, backtick, brackets and the Markdown marks * " ' | and :, so an entry in bold, quotes or a table cell is the path
     alone, and a folder such as @org (a scoped package) can be listed.
  4. Every index entry that names an AGENTS.md points to one that exists.
  5. A child AGENTS.md has the sections Purpose, Ownership, Local Contracts, Work Guidance, Verification and Child DOX Index, in that order.

Hidden folders and generated ones (node_modules, target, dist, build, out, coverage, venv, vendor, __pycache__ and the like) are skipped.
Prints one line "DOX FAIL: <problem>" per problem, then "DOX PASS" or "DOX FAIL"; exit code 0 on pass, 1 on fail. It reads files and writes
nothing. A pass says the tree is well formed, not that the docs are true.

Usage: python3 scripts/dox_lint.py [PROJECT_ROOT]      (default: the current folder)
Standard library only; Python 3.8 or later.
"""

from __future__ import annotations

import os
import re
import sys
from pathlib import Path

DOC = "AGENTS.md"
FRAMEWORK_MARKER = "# DOX framework"
INDEX_HEADING = "## Child DOX Index"
SECTIONS = ["Purpose", "Ownership", "Local Contracts", "Work Guidance", "Verification", "Child DOX Index"]
MANIFESTS = {"Cargo.toml", "package.json", "pyproject.toml", "setup.py", "go.mod", "pom.xml", "build.gradle", "build.gradle.kts"}
IGNORED = {"node_modules", "target", "dist", "build", "cdk.out", "venv", "__pycache__", "vendor", "coverage", "out", "test-results",
           "htmlcov", "playwright-report"}
DATA_ROOT = "fixtures"
PART = r"[^\s`()\[\]<>{}/*\"'|:]+"
ENTRY = re.compile(r"(?<![^\s`()\[\]<>{}*\"'|:])" + PART + r"(?:/" + PART + r")*/AGENTS\.md")
HEADING = re.compile(r"^" + re.escape(INDEX_HEADING) + r"[ \t]*$", re.M)


def skipped(name: str) -> bool:
    return name.startswith(".") or name in IGNORED


def read(path: Path) -> str:
    """The whole text of a doc; one that cannot be read is empty."""
    try:
        return path.read_bytes().decode("utf-8", "replace")
    except OSError:
        return ""


def index_section(text: str) -> str:
    """The text below the index heading, up to the next "## " heading. The same words in a bullet above it are prose."""
    heading = HEADING.search(text)
    if heading is None:
        return ""
    rest = text[heading.end():]
    following = re.search(r"^## ", rest, re.M)
    return rest[: following.start()] if following else rest


def walk(root: Path):
    """(folder, file names) of every folder below the root that is not skipped; links are never followed."""
    for current, dirs, files in os.walk(root):
        dirs[:] = sorted(d for d in dirs if not skipped(d) and not os.path.islink(os.path.join(current, d)))
        yield Path(current), files


def in_data_root(rel: Path) -> bool:
    return DATA_ROOT in rel.parts


def lint(root) -> list:
    """The problems of the tree at `root`, one sentence each; empty for a well-formed tree."""
    root = Path(root)
    root_doc = root / DOC
    if not root_doc.is_file():
        return ["missing root AGENTS.md"]
    problems = []
    root_text = read(root_doc)
    if not re.search(r"^" + re.escape(FRAMEWORK_MARKER) + r"[ \t]*$", root_text, re.M):
        problems.append("AGENTS.md lacks the DOX framework section ('%s')" % FRAMEWORK_MARKER)
    if not HEADING.search(root_text):
        problems.append("AGENTS.md lacks '%s'" % INDEX_HEADING)
    docs, tops = [], set()
    for current, files in walk(root):
        rel = current.relative_to(root)
        if not rel.parts:
            continue
        if files:
            tops.add(rel.parts[0])
        if DOC in files:
            docs.append(current / DOC)
        manifest = sorted(MANIFESTS.intersection(files))
        if manifest and DOC not in files and not in_data_root(rel):
            problems.append("%s: missing AGENTS.md (package manifest %s)" % (rel.as_posix(), manifest[0]))
    for top in sorted(tops):
        if not (root / top / DOC).is_file() and not any(p.startswith(top + ":") for p in problems):
            problems.append("%s: missing AGENTS.md (top-level folder)" % top)
    for doc in sorted(docs):
        problems += child_problems(root, doc)
    for doc in [root_doc] + sorted(docs):
        for entry in ENTRY.findall(index_section(read(doc))):
            if not (doc.parent / entry).is_file() and not (root / entry).is_file():
                problems.append("%s: index entry %s does not exist" % (doc.relative_to(root).as_posix(), entry))
    return problems


def child_problems(root: Path, doc: Path) -> list:
    """Rules 3 and 5 for one child doc: its sections in order, and its line in the index of its nearest parent doc."""
    problems = []
    rel = doc.relative_to(root).as_posix()
    text = read(doc)
    positions = []
    for name in SECTIONS:
        found = re.search(r"^## %s[ \t]*$" % re.escape(name), text, re.M)
        if found is None:
            problems.append("%s: missing section '## %s'" % (rel, name))
        else:
            positions.append(found.start())
    if positions != sorted(positions):
        problems.append("%s: DOX sections out of order (expected %s)" % (rel, ", ".join(SECTIONS)))
    parent = doc.parent.parent
    while parent != root and not (parent / DOC).is_file():
        parent = parent.parent
    listed = {entry[2:] if entry.startswith("./") else entry for entry in ENTRY.findall(index_section(read(parent / DOC)))}
    if doc.relative_to(parent).as_posix() not in listed and rel not in listed:
        problems.append("%s: not listed in the Child DOX Index of %s" % (rel, (parent / DOC).relative_to(root).as_posix()))
    return problems


def main(argv=None) -> int:
    args = sys.argv[1:] if argv is None else argv
    problems = lint(Path(args[0]) if args else Path.cwd())
    for problem in problems:
        print("DOX FAIL: %s" % problem)
    print("DOX FAIL" if problems else "DOX PASS")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
