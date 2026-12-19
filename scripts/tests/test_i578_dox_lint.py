"""Issue 578: the DOX lint that the lifecycle pack ships for the setting `run.dox = hard`, and the line the self-check prints for it.

The lint is `lifecycle/pack/.agents/skills/lifecycle-delivery/references/dox_lint.py`: one file, standard library only, Python 3.8 or later. A delivered
repository whose root AGENTS.md names it under `## Verification` holds a copy at `scripts/dox_lint.py` and runs it as its own docs gate: it prints one
`DOX FAIL: <problem>` line per problem and a last line `DOX PASS` or `DOX FAIL`, and exits 0 or 1. The hard starter is
`crates/ham-core/assets/dox-root-hard.md`, the off starter `crates/ham-core/assets/dox-root-off.md`; the on starter is the pack's own
`references/dox-root.md`.

The self-check (`lifecycle_check.py`) runs the lint when the root AGENTS.md of the checked repository names it under Verification
and
prints one information line `DOX-LINT PASS`, `DOX-LINT FAIL <first problem>` or `DOX-LINT NA <why>` before its last line. The line joins no check: the
exit code and the counts of the last line stay as they were. The repositories are built at run time with git; no network.
"""

from __future__ import annotations

import importlib.util
import re
import subprocess  # nosec B404: tests start the scripts under test and git with argument lists, never a shell
import sys
import tempfile
import unittest
from pathlib import Path
from subprocess import CompletedProcess, SubprocessError, TimeoutExpired  # nosec B404: the stand-ins of a run, no process is started

REPO = Path(__file__).resolve().parents[2]
SKILLS = REPO / "lifecycle" / "pack" / ".agents" / "skills"
REFERENCES = SKILLS / "lifecycle-delivery" / "references"
LINT = REFERENCES / "dox_lint.py"
ON = REFERENCES / "dox-root.md"
ASSETS = REPO / "crates" / "ham-core" / "assets"
HARD = ASSETS / "dox-root-hard.md"
OFF = ASSETS / "dox-root-off.md"
CHECK = SKILLS / "lifecycle-check" / "scripts" / "lifecycle_check.py"

CHILD = ("# {name}\n\n## Purpose\n\nThe {name} of the project.\n\n## Ownership\n\nOwns its files.\n\n## Local Contracts\n\nNone.\n\n## Work Guidance\n\n"
         "## Verification\n\n`python3 -m unittest`\n\n## Child DOX Index\n\nNone.\n")


def read(path: Path) -> str:
    if not path.is_file():
        raise AssertionError("%s does not exist: no DOX starter or lint of run.dox ships there" % path.relative_to(REPO))
    return path.read_text(encoding="utf-8")


def lint(root: Path) -> tuple:
    read(LINT)
    done = subprocess.run([sys.executable, "-I", "-B", str(LINT), str(root)], capture_output=True, text=True)  # nosec B603: argument list, no shell, the script under test  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here, no shell; the interpreter runs the script under test
    return done.returncode, done.stdout, done.stderr


def seeded_tree(root: Path, starter: str = "") -> Path:
    """A delivered DOX tree: the hard root with its index filled, a child doc per top-level folder, one manifest folder with its doc."""
    text = starter or read(HARD)
    index = "- `src/AGENTS.md`: the code.\n- `tests/AGENTS.md`: the tests.\n"
    text = re.sub(r"(?s)(\n## Child DOX Index\n\n).*$", lambda m: m.group(1) + index, text, count=1)
    (root / "AGENTS.md").write_text(text, encoding="utf-8")
    for name in ("src", "tests", "src/app"):
        (root / name).mkdir(parents=True, exist_ok=True)
        (root / name / "AGENTS.md").write_text(CHILD.format(name=name), encoding="utf-8")
    # A doc is listed in the index of its nearest parent doc: src/app in src/AGENTS.md.
    src = CHILD.format(name="src").replace("## Child DOX Index\n\nNone.\n", "## Child DOX Index\n\n- `app/AGENTS.md`: the app package.\n")
    (root / "src" / "AGENTS.md").write_text(src, encoding="utf-8")
    (root / "src" / "main.py").write_text("print('hi')\n", encoding="utf-8")
    (root / "src" / "app" / "pyproject.toml").write_text("[project]\nname = 'app'\n", encoding="utf-8")
    (root / "tests" / "test_main.py").write_text("import unittest\n", encoding="utf-8")
    return root


class Scratch(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="i578-")
        self.root = Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()


class I578StartersCase(unittest.TestCase):
    """The three texts of the starter: one file each, the on text the pack's own."""

    def test_i578_the_off_starter_has_dox_off_as_its_first_line_and_no_framework(self) -> None:
        text = read(OFF)
        self.assertEqual(text.split("\n", 1)[0], "DOX off")
        self.assertNotIn("# DOX framework", text)
        self.assertTrue(text.endswith("\n"))
        self.assertTrue(text.isascii())
        self.assertIn("run.dox", text, "the text says how to turn DOX on again")

    def test_i578_the_hard_starter_is_the_on_starter_with_a_verification_section_that_names_the_lint(self) -> None:
        on, hard = read(ON), read(HARD)
        at = on.rindex("\n## Child DOX Index\n") + 1
        self.assertTrue(hard.startswith(on[:at]), "the framework text and the project part are the on text")
        self.assertTrue(hard.endswith(on[at:]), "the index is the on text")
        section = hard[at:len(hard) - len(on) + at]
        self.assertTrue(section.startswith("## Verification\n"), section)
        self.assertTrue(section.endswith("\n\n"), section)
        for needle in ("`python3 scripts/dox_lint.py`", "DOX PASS", "references/dox_lint.py", "lifecycle-delivery", "keep", "child doc"):
            self.assertIn(needle, section)
        self.assertEqual(hard.count("## Verification"), on.count("## Verification") + 1)
        self.assertTrue(hard.isascii())

    def test_i578_the_on_starter_is_unchanged_and_names_no_lint(self) -> None:
        text = read(ON)
        self.assertNotIn("dox_lint", text)
        self.assertNotIn("\n## Verification\n", text)


class I578LintCase(Scratch):
    """The shipped lint on a seeded tree and on the two faults the issue names."""

    def test_i578_the_lint_is_one_stdlib_file_for_python_3_8(self) -> None:
        text = read(LINT)
        self.assertTrue(text.startswith("#!/usr/bin/env python3\n"))
        self.assertIn("Python 3.8 or later", text)
        imports = set(re.findall(r"(?m)^(?:from|import) ([a-z_]+)", text))
        self.assertLessEqual(imports, {"__future__", "os", "re", "sys", "pathlib"}, imports)
        self.assertNotIn("lambda", text)
        self.assertTrue(text.isascii())
        self.assertNotRegex(text, r"\bscripts/(?:lib|tests|verify|fleet)\b", "no rule of this repository's own layout")

    def test_i578_the_lint_passes_a_seeded_tree(self) -> None:
        root = seeded_tree(self.root)
        code, out, err = lint(root)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(out, "DOX PASS\n")

    def test_i578_the_lint_fails_a_missing_child_doc(self) -> None:
        root = seeded_tree(self.root)
        (root / "docs").mkdir()
        (root / "docs" / "guide.md").write_text("# Guide\n", encoding="utf-8")
        code, out, _ = lint(root)
        self.assertEqual(code, 1, out)
        self.assertEqual(out.strip().split("\n")[-1], "DOX FAIL")
        self.assertIn("DOX FAIL: docs: missing AGENTS.md (top-level folder)", out)

    def test_i578_the_lint_fails_a_manifest_folder_without_a_doc(self) -> None:
        root = seeded_tree(self.root)
        (root / "src" / "web").mkdir()
        (root / "src" / "web" / "package.json").write_text("{}\n", encoding="utf-8")
        code, out, _ = lint(root)
        self.assertEqual(code, 1, out)
        self.assertIn("DOX FAIL: src/web: missing AGENTS.md (package manifest package.json)", out)

    def test_i578_the_lint_fails_a_missing_index_line(self) -> None:
        root = seeded_tree(self.root)
        text = read(root / "AGENTS.md").replace("- `tests/AGENTS.md`: the tests.\n", "")
        (root / "AGENTS.md").write_text(text, encoding="utf-8")
        code, out, _ = lint(root)
        self.assertEqual(code, 1, out)
        self.assertIn("DOX FAIL: tests/AGENTS.md: not listed in the Child DOX Index of AGENTS.md", out)

    def test_i578_an_index_line_of_a_longer_folder_name_does_not_list_a_shorter_one(self) -> None:
        """`webapp/AGENTS.md` in the index is no line for `app/AGENTS.md`: an entry is compared whole, never as a part of a longer path."""
        root = self.root
        (root / "AGENTS.md").write_text("# DOX framework\n\n## Child DOX Index\n\n- `webapp/AGENTS.md`: the web app.\n", encoding="utf-8")
        for name in ("webapp", "app"):
            (root / name).mkdir()
            (root / name / "AGENTS.md").write_text(CHILD.format(name=name), encoding="utf-8")
        code, out, _ = lint(root)
        self.assertEqual(code, 1, out)
        self.assertIn("DOX FAIL: app/AGENTS.md: not listed in the Child DOX Index of AGENTS.md", out)
        self.assertNotIn("webapp/AGENTS.md: not listed", out)
        # A Markdown link and a leading ./ still list the doc.
        (root / "AGENTS.md").write_text("# DOX framework\n\n## Child DOX Index\n\n- [web](webapp/AGENTS.md)\n- `./app/AGENTS.md`: the app.\n", encoding="utf-8")
        self.assertEqual(lint(root)[:2], (0, "DOX PASS\n"))

    def test_i578_the_lint_fails_a_dangling_index_line_sections_out_of_order_and_a_root_without_the_framework(self) -> None:
        root = seeded_tree(self.root)
        text = read(root / "AGENTS.md").replace("- `tests/AGENTS.md`: the tests.\n", "- `tests/AGENTS.md`: the tests.\n- `gone/AGENTS.md`: nothing.\n")
        (root / "AGENTS.md").write_text(text, encoding="utf-8")
        child = ("# tests\n\n## Ownership\n\nOwns its files.\n\n## Purpose\n\nThe tests.\n\n## Local Contracts\n\n## Work Guidance\n\n"
                 "## Verification\n\n## Child DOX Index\n\nNone.\n")
        (root / "tests" / "AGENTS.md").write_text(child, encoding="utf-8")
        code, out, _ = lint(root)
        self.assertEqual(code, 1, out)
        self.assertIn("DOX FAIL: AGENTS.md: index entry gone/AGENTS.md does not exist", out)
        self.assertIn("DOX FAIL: tests/AGENTS.md: DOX sections out of order", out)
        (root / "AGENTS.md").write_text("# My project\n", encoding="utf-8")
        _, out, _ = lint(root)
        self.assertIn("DOX FAIL: AGENTS.md lacks the DOX framework section ('# DOX framework')", out)
        self.assertIn("DOX FAIL: AGENTS.md lacks '## Child DOX Index'", out)

    def test_i578_the_lint_skips_hidden_generated_and_fixture_folders(self) -> None:
        root = seeded_tree(self.root)
        for rel in (".git/config", "node_modules/x/package.json", "build/out.txt", "src/__pycache__/m.pyc", "tests/fixtures/repo/package.json"):
            (root / rel).parent.mkdir(parents=True, exist_ok=True)
            (root / rel).write_text("x\n", encoding="utf-8")
        code, out, _ = lint(root)
        self.assertEqual((code, out), (0, "DOX PASS\n"))

    def test_i578_the_copied_lint_needs_the_child_doc_of_scripts_that_the_hard_starter_names(self) -> None:
        """The copy is a file in scripts/: the lint asks for that folder's doc, and the hard starter says so."""
        root = seeded_tree(self.root)
        (root / "scripts").mkdir()
        (root / "scripts" / "dox_lint.py").write_text(read(LINT), encoding="utf-8")
        code, out, _ = lint(root)
        self.assertEqual(code, 1, out)
        self.assertIn("DOX FAIL: scripts: missing AGENTS.md (top-level folder)", out)
        self.assertIn("scripts/, so that folder needs its child doc", read(HARD))

    def test_i578_the_lint_fails_a_missing_root(self) -> None:
        code, out, _ = lint(self.root)
        self.assertEqual(code, 1, out)
        self.assertEqual(out.strip().split("\n"), ["DOX FAIL: missing root AGENTS.md", "DOX FAIL"])


def check_cases():
    """The golden repositories of the self-check's own tests (`build`, `spec_of`), loaded from that module."""
    spec = importlib.util.spec_from_file_location("i578_lifecycle_check_cases", REPO / "scripts" / "tests" / "test_lifecycle_check.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


CASES = check_cases()
PROJECT = ("A small calculator library.\n\nBuild: `python3 -m compileall calc.py`. Test: `python3 -m unittest discover -s tests`.\n\n"
           "Layout: calc.py, tests/.\n")


def hard_root(index: str) -> str:
    text = re.sub(r"(?s)(\n# Project\n\n).*?(\n## Verification\n)", lambda m: m.group(1) + PROJECT + m.group(2), read(HARD), count=1)
    return re.sub(r"(?s)(\n## Child DOX Index\n\n).*$", lambda m: m.group(1) + index, text, count=1)


BOTH = "- `docs/AGENTS.md`: the specification.\n- `tests/AGENTS.md`: the tests.\n"


def with_hard_root(index: str = BOTH, child: bool = True):
    """The golden run delivers a hard root; with `child` a doc for each of its two top-level folders (docs/ holds the spec, tests/ the tests)."""
    def mutation(specs):
        files = CASES.spec_of(specs, "deliver")["files"]
        files["AGENTS.md"] = hard_root(index)
        if child:
            files["docs/AGENTS.md"] = CHILD.format(name="docs")
            files["tests/AGENTS.md"] = CHILD.format(name="tests")
    return mutation


def self_check(repo: Path) -> tuple:
    done = subprocess.run([sys.executable, "-I", "-B", str(CHECK), "--repo", str(repo)], capture_output=True, text=True)  # nosec B603: argument list, no shell, the script under test  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here, no shell; the interpreter runs the script under test
    return done.returncode, done.stdout, done.stderr


def dox_lines(out: str) -> list:
    return [line for line in out.split("\n") if line.startswith("DOX-LINT ")]


class I578SelfCheckCase(Scratch):
    """The self-check reports the shipped lint's result for a root that names it, and changes no verdict."""

    def last(self, out: str) -> str:
        return out.strip().split("\n")[-1]

    def test_i578_a_hard_root_with_its_tree_prints_dox_lint_pass_before_the_last_line(self) -> None:
        repo = CASES.build(self.root, with_hard_root())
        code, out, err = self_check(repo)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(dox_lines(out), ["DOX-LINT PASS (scripts/dox_lint.py named under Verification; the pack's copy ran: DOX PASS)"])
        lines = out.strip().split("\n")
        self.assertEqual(lines[-2], dox_lines(out)[0], "the line sits right before the last line")
        self.assertEqual(self.last(out), "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")
        self.assertEqual(CASES.verdicts(out), {"LC-%d" % n: "PASS" for n in range(1, 9)})

    def test_i578_a_missing_index_line_prints_dox_lint_fail_and_the_exit_code_and_counts_stay(self) -> None:
        repo = CASES.build(self.root, with_hard_root(index="- `docs/AGENTS.md`: the specification.\n"))
        code, out, err = self_check(repo)
        self.assertEqual((code, err), (0, ""), out)
        self.assertEqual(dox_lines(out), ["DOX-LINT FAIL tests/AGENTS.md: not listed in the Child DOX Index of AGENTS.md"])
        self.assertEqual(self.last(out), "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0", "the lint's result joins no check")

    def test_i578_a_missing_child_doc_prints_dox_lint_fail(self) -> None:
        repo = CASES.build(self.root, with_hard_root(index="None yet.\n", child=False))
        code, out, _ = self_check(repo)
        self.assertEqual(code, 0, out)
        self.assertEqual(len(dox_lines(out)), 1, out)
        self.assertTrue(dox_lines(out)[0].startswith("DOX-LINT FAIL "), out)
        self.assertIn("missing AGENTS.md (top-level folder)", dox_lines(out)[0])
        self.assertEqual(self.last(out), "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")

    def test_i578_a_root_that_names_no_lint_prints_no_dox_lint_line(self) -> None:
        for name, mutation in (("golden", None), ("on starter", CASES.m_a_dox_tree)):
            with self.subTest(case=name):
                root = self.root / name.replace(" ", "-")
                root.mkdir()
                repo = CASES.build(root, mutation)
                code, out, _ = self_check(repo)
                self.assertEqual(code, 0, out)
                self.assertEqual(dox_lines(out), [])
                self.assertEqual(self.last(out), "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")

    def test_i578_a_failed_check_keeps_its_exit_code_and_counts_beside_the_line(self) -> None:
        def both(specs):
            with_hard_root()(specs)
            CASES.m_no_readme(specs)
        repo = CASES.build(self.root, both)
        code, out, _ = self_check(repo)
        self.assertEqual(code, 1, out)
        self.assertEqual([line[:13] for line in dox_lines(out)], ["DOX-LINT PASS"], out)
        self.assertEqual(self.last(out), "LIFECYCLE-CHECK FAIL LC-7 pass=7 na=0 fail=1")

    def test_i578_the_line_is_na_when_the_pack_has_no_lint_beside_the_self_check(self) -> None:
        repo = CASES.build(self.root, with_hard_root())
        lone = self.root / "lone" / "lifecycle_check.py"
        lone.parent.mkdir()
        lone.write_text(read(CHECK), encoding="utf-8")
        done = subprocess.run([sys.executable, "-I", "-B", str(lone), "--repo", str(repo)], capture_output=True, text=True)  # nosec B603: argument list, no shell, the script under test  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here, no shell; the interpreter runs the script under test
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(len(dox_lines(done.stdout)), 1, done.stdout)
        self.assertTrue(dox_lines(done.stdout)[0].startswith("DOX-LINT NA "), done.stdout)
        self.assertEqual(self.last(done.stdout), "LIFECYCLE-CHECK PASS pass=8 na=0 fail=0")



class I578SelfCheckLintEndsCase(Scratch):
    """The lint line never changes the self-check's verdict: a lint that ends without a verdict, or cannot run or finish, is NA."""

    def module(self):
        spec = importlib.util.spec_from_file_location("i578_lifecycle_check_module", CHECK)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        self.assertTrue(hasattr(mod, "dox_lint_line"), "the self-check has no DOX-LINT line")
        (self.root / "AGENTS.md").write_text(hard_root("None yet.\n"), encoding="utf-8")
        return mod

    def test_i578_a_lint_that_cannot_run_or_finish_is_na_and_raises_nothing(self) -> None:
        mod = self.module()
        for exc in (OSError("no interpreter"), TimeoutExpired(["python3"], 600)):  # nosemgrep: dangerous-subprocess-use-audit -- an exception object for the stand-in, no process is started
            with self.subTest(exc=type(exc).__name__):
                def refuse(*args, **kwargs):
                    raise exc
                real, mod.subprocess.run = mod.subprocess.run, refuse
                try:
                    line = mod.dox_lint_line(self.root)
                except (OSError, SubprocessError) as raised:
                    line = "raised %s" % type(raised).__name__
                finally:
                    mod.subprocess.run = real
                self.assertTrue(line.startswith("DOX-LINT NA the lint could not run: "), line)

    def test_i578_a_lint_that_ends_without_a_verdict_is_na(self) -> None:
        mod = self.module()

        def crashed(*args, **kwargs):
            return CompletedProcess(args, 1, stdout="", stderr="Traceback")  # nosemgrep: dangerous-subprocess-use-audit -- the result of the stand-in, no process is started
        real, mod.subprocess.run = mod.subprocess.run, crashed
        try:
            line = mod.dox_lint_line(self.root)
        finally:
            mod.subprocess.run = real
        self.assertEqual(line, "DOX-LINT NA the lint ended with exit 1")

if __name__ == "__main__":
    unittest.main()
