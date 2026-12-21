"""Tests for scripts/dox_lint.py: the package-manifest rule, fixture repositories and shipped content.

A directory with a package manifest is a durable boundary and needs an AGENTS.md, except a
fixture repository nested under the top-level fixtures/ data root: its files are test data that
agents receive byte for byte, and fixtures/AGENTS.md owns them (criteria doxRequiredDirs lists
"fixtures", not the repos inside it).

lifecycle/pack/ holds content that ships to the repositories of coding runs (the lifecycle contract is a file named
AGENTS.md in that pack). It is the shipped file, not a DOX document of this repository, so the lint leaves its
AGENTS.md alone; lifecycle/AGENTS.md owns the directory.

Issue 505 (I505DefenseCase): an index entry written `./api/AGENTS.md` is judged as `api/AGENTS.md`; a child is listed only by a whole
entry, never by a substring of a longer one; a doc with invalid UTF-8 gives one DOX FAIL line and no traceback; a raw token over 256
characters is skipped and a long-token index lints in under 1 s; a crash in lint prints one `DOX FAIL: lint error:` line.
"""

from __future__ import annotations

import contextlib
import io
import json
import subprocess  # nosec B404: the tests start the lint under test with the interpreter and an argument list, never a shell
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts"))

ROOT_DOC = "# DOX framework\n\n## Child DOX Index\n\n| Path | Covers |\n| --- | --- |\n{rows}"
CHILD = ("# {name}\n\n## Purpose\n\n## Ownership\n\n## Local Contracts\n\n## Work Guidance\n\n"
         "## Verification\n\n## Child DOX Index\n\nNone.\n")


class DoxLintCase(unittest.TestCase):
    def setUp(self) -> None:
        import dox_lint  # noqa: PLC0415 (imported after sys.path setup)
        self.lint = dox_lint.lint
        self.root = Path(tempfile.mkdtemp(prefix="dox-lint-"))

    def tree(self, children: list[str]) -> None:
        rows = "".join(f"| `{c}/AGENTS.md` | x |\n" for c in children)
        (self.root / "AGENTS.md").write_text(ROOT_DOC.format(rows=rows))
        for c in children:
            (self.root / c).mkdir(parents=True, exist_ok=True)
            (self.root / c / "AGENTS.md").write_text(CHILD.format(name=c))

    def test_fixture_repository_with_a_manifest_needs_no_agents_md(self) -> None:
        self.tree(["fixtures"])
        repo = self.root / "fixtures" / "token-bench" / "F2"
        repo.mkdir(parents=True)
        (repo / "pyproject.toml").write_text("[project]\nname = \"f2\"\n")
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    def test_manifest_outside_fixtures_still_needs_agents_md(self) -> None:
        self.tree(["crates"])
        pkg = self.root / "crates" / "demo"
        pkg.mkdir(parents=True)
        (pkg / "Cargo.toml").write_text("[package]\nname = \"demo\"\n")
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertIn("crates/demo: missing AGENTS.md (package manifest Cargo.toml)", result.errors)

    def test_fixtures_itself_still_needs_agents_md(self) -> None:
        self.tree([])
        (self.root / "fixtures" / "x").mkdir(parents=True)
        (self.root / "fixtures" / "x" / "pyproject.toml").write_text("")
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertIn("fixtures: missing AGENTS.md (top-level directory)", result.errors)

    def test_a_prose_mention_of_the_index_heading_does_not_start_the_index_section(self) -> None:
        # The index starts at the heading line. The words quoted in a bullet above it (a test contract that describes a DOX tree and
        # names `ghost/AGENTS.md` as a dangling entry) are prose: they must not turn every later `x/AGENTS.md` into an index entry.
        self.tree(["api"])
        child = self.root / "api" / "AGENTS.md"
        text = child.read_text()
        child.write_text(text.replace(
            "## Local Contracts\n",
            "## Local Contracts\n\n- The starter ends in the one `## Child DOX Index`; a variant lists `ghost/AGENTS.md`.\n",
        ))
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    def test_shipped_pack_agents_md_is_not_a_dox_document(self) -> None:
        self.tree(["lifecycle"])
        pack = self.root / "lifecycle" / "pack"
        pack.mkdir(parents=True)
        (pack / "AGENTS.md").write_text("# Development lifecycle\n\n1. Goal card.\n2. Research.\n")
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    def test_the_same_file_elsewhere_under_lifecycle_is_still_checked(self) -> None:
        self.tree(["lifecycle"])
        other = self.root / "lifecycle" / "other"
        other.mkdir(parents=True)
        (other / "AGENTS.md").write_text("# Development lifecycle\n")
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertIn("lifecycle/other/AGENTS.md: missing section '## Purpose'", result.errors)
        self.assertIn("lifecycle/other/AGENTS.md: not listed in the Child DOX Index of lifecycle/AGENTS.md", result.errors)

    def test_only_lifecycle_pack_is_shipped_content(self) -> None:
        self.tree(["crates"])
        pack = self.root / "crates" / "pack"
        pack.mkdir(parents=True)
        (pack / "AGENTS.md").write_text("# Development lifecycle\n")
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertIn("crates/pack/AGENTS.md: missing section '## Purpose'", result.errors)

    def test_a_directory_holding_only_shipped_content_still_needs_its_own_agents_md(self) -> None:
        self.tree([])
        pack = self.root / "lifecycle" / "pack"
        pack.mkdir(parents=True)
        (pack / "AGENTS.md").write_text("# Development lifecycle\n")
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertIn("lifecycle: missing AGENTS.md (top-level directory)", result.errors)

    def test_a_manifest_inside_shipped_content_needs_no_agents_md(self) -> None:
        self.tree(["lifecycle"])
        scripts = self.root / "lifecycle" / "pack" / "tools"
        scripts.mkdir(parents=True)
        (scripts / "pyproject.toml").write_text("[project]\nname = \"x\"\n")
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)




class ShippedPluginCase(unittest.TestCase):
    """engine/plugins/harness-rounds ships into the worker image as a plugin folder: its package.json is the manifest the engine
    reads, not a package of this repository, and engine/plugins/AGENTS.md owns it. The goal plugin folder is fetched at build and is not in the
    tree, so a goal folder with a manifest is an ordinary folder that needs its own AGENTS.md."""

    def setUp(self) -> None:
        import dox_lint  # noqa: PLC0415 (imported after sys.path setup)
        self.lint = dox_lint.lint
        self.root = Path(tempfile.mkdtemp(prefix="dox-lint-plugins-"))
        (self.root / "AGENTS.md").write_text(ROOT_DOC.format(rows="| `engine/AGENTS.md` | x |\n"))
        (self.root / "engine").mkdir()
        (self.root / "engine" / "AGENTS.md").write_text(CHILD.format(name="engine").replace("None.\n", "| `plugins/AGENTS.md` | x |\n"))
        (self.root / "engine" / "plugins").mkdir()
        (self.root / "engine" / "plugins" / "AGENTS.md").write_text(CHILD.format(name="plugins"))

    def test_the_observer_plugin_folder_needs_no_agents_md_for_its_package_json(self) -> None:
        for name in ("harness-rounds",):
            (self.root / "engine" / "plugins" / name).mkdir()
            (self.root / "engine" / "plugins" / name / "package.json").write_text("{}\n")
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    def test_a_goal_folder_with_a_manifest_is_no_longer_exempt(self) -> None:
        goal = self.root / "engine" / "plugins" / "goal"
        goal.mkdir()
        (goal / "package.json").write_text("{}\n")
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertIn("engine/plugins/goal: missing AGENTS.md (package manifest package.json)", result.errors)

    def test_another_folder_under_engine_plugins_with_a_manifest_still_needs_one(self) -> None:
        other = self.root / "engine" / "plugins" / "other"
        other.mkdir()
        (other / "package.json").write_text("{}\n")
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertIn("engine/plugins/other: missing AGENTS.md (package manifest package.json)", result.errors)


class I505DefenseCase(unittest.TestCase):
    """Issue 505: index entries come from a length-capped tokenizer with `./` removed, reads are strict UTF-8 then replacement, and a crash in
    lint is one DOX FAIL line. Tests named `_control` pass on the base too; the others were red on the base."""

    def setUp(self) -> None:
        import dox_lint  # noqa: PLC0415 (imported after sys.path setup)
        self.dox_lint = dox_lint
        self.lint = dox_lint.lint
        self.root = Path(tempfile.mkdtemp(prefix="dox-lint-i505-"))

    def write(self, rel: str, text: str) -> Path:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def nested(self, root_rows: str, api_rows: str) -> None:
        # The root lists api; api is a child that is also a parent of api/v1.
        self.write("AGENTS.md", ROOT_DOC.format(rows=root_rows))
        self.write("api/AGENTS.md", CHILD.format(name="api").replace("None.\n", api_rows))
        self.write("api/v1/AGENTS.md", CHILD.format(name="v1"))

    def run_cli(self, timeout: float = 30) -> subprocess.CompletedProcess:
        return subprocess.run([sys.executable, "-B", str(REPO / "scripts" / "dox_lint.py"), str(self.root)],  # nosec B603: list argv and no shell  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
                              capture_output=True, text=True, timeout=timeout, check=False)

    # a. golden-dot-slash-index
    def test_i505_golden_dot_slash_index_control(self) -> None:
        self.nested("| `./api/AGENTS.md` | x |\n", "| `./v1/AGENTS.md` | x |\n")
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    def test_i505_golden_root_relative_nested_entry_control(self) -> None:
        self.nested("| `./api/AGENTS.md` | x |\n", "| `api/v1/AGENTS.md` | x |\n")
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    def test_i505_dot_slash_ghost_entry_is_reported_without_the_prefix(self) -> None:
        self.nested("| `./api/AGENTS.md` | x |\n| `./ghost/AGENTS.md` | x |\n", "| `./v1/AGENTS.md` | x |\n")
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertEqual(result.errors, ["AGENTS.md: index entry ghost/AGENTS.md does not exist"])

    def test_i505_a_parent_dir_entry_keeps_its_dot_dot(self) -> None:
        # `./` is removed one prefix at a time; `../` is a different path and stays (lstrip("./") would eat it too).
        self.nested("| `./api/AGENTS.md` | x |\n", "| `./v1/AGENTS.md` | x |\n| `./../ghost/AGENTS.md` | x |\n")
        result = self.lint(self.root)
        self.assertEqual(result.errors, ["api/AGENTS.md: index entry ../ghost/AGENTS.md does not exist"])

    # b. listing matches whole entries, not substrings
    def test_i505_a_longer_entry_does_not_list_a_child_by_substring(self) -> None:
        self.write("AGENTS.md", ROOT_DOC.format(rows="| `xapi/AGENTS.md` | x |\n"))
        self.write("api/AGENTS.md", CHILD.format(name="api"))
        self.write("xapi/AGENTS.md", CHILD.format(name="xapi"))
        result = self.lint(self.root)
        self.assertFalse(result.ok)
        self.assertEqual(result.errors, ["api/AGENTS.md: not listed in the Child DOX Index of AGENTS.md"])

    def test_i505_real_tree_row_shapes_control(self) -> None:
        # Shapes of rows in this repository's own indexes: a table row, a bullet with a backticked entry, an entry ending a sentence,
        # an entry in angle brackets and an entry followed by a colon.
        rows = ("| `api/AGENTS.md` | x |\n- `web/AGENTS.md` (the site; see `docs`)\n- Docs live in docs/AGENTS.md.\n"
                "- <tools/AGENTS.md>\n- lib/AGENTS.md: helpers\n")
        self.write("AGENTS.md", ROOT_DOC.format(rows=rows))
        for name in ("api", "web", "docs", "tools", "lib"):
            self.write(f"{name}/AGENTS.md", CHILD.format(name=name))
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    # c. broken-non-utf8-doc
    def assert_one_utf8_failure(self, rel: str) -> None:
        proc = self.run_cli()
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertNotIn("Traceback", proc.stdout)
        self.assertNotIn("Traceback", proc.stderr)
        lines = proc.stdout.strip().splitlines()
        self.assertEqual(lines[-1], "DOX FAIL")
        utf8 = [line for line in lines if "not valid UTF-8" in line]
        self.assertEqual(len(utf8), 1, lines)
        self.assertTrue(utf8[0].startswith(f"DOX FAIL: {rel}: "), utf8)
        # The broken file is the only problem of the tree: exactly one "DOX FAIL: " line in total, not one per rule that read the replaced text.
        problems = [line for line in lines if line.startswith("DOX FAIL: ")]
        self.assertEqual(len(problems), 1, lines)

    def test_i505_broken_non_utf8_doc_in_a_child_that_is_a_parent(self) -> None:
        self.nested("| `api/AGENTS.md` | x |\n", "| `v1/AGENTS.md` | x |\n")
        doc = self.root / "api" / "AGENTS.md"
        doc.write_bytes(doc.read_bytes().replace(b"## Purpose\n", b"## Purpose\n\nbad \xff\xfe bytes\n"))
        self.assert_one_utf8_failure("api/AGENTS.md")

    def test_i505_broken_non_utf8_doc_in_the_root(self) -> None:
        self.nested("| `api/AGENTS.md` | x |\n", "| `v1/AGENTS.md` | x |\n")
        doc = self.root / "AGENTS.md"
        doc.write_bytes(doc.read_bytes().replace(b"# DOX framework\n", b"# DOX framework\n\nbad \xff\xfe bytes\n"))
        self.assert_one_utf8_failure("AGENTS.md")

    def test_i505_a_valid_replacement_character_passes_control(self) -> None:
        self.nested("| `api/AGENTS.md` | x |\n", "| `v1/AGENTS.md` | x |\n")
        doc = self.root / "api" / "AGENTS.md"
        doc.write_text(doc.read_text(encoding="utf-8").replace("## Purpose\n", "## Purpose\n\nA \ufffd sign.\n"), encoding="utf-8")
        proc = self.run_cli()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(proc.stdout.strip().splitlines()[-1], "DOX PASS")

    # d. token limit
    def test_i505_an_entry_over_the_token_limit_is_skipped(self) -> None:
        entry = "x" * 247 + "/AGENTS.md"
        self.assertEqual(len(entry), 257)
        self.write("AGENTS.md", ROOT_DOC.format(rows=f"| `{entry}` | x |\n"))
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    def test_i505_an_entry_at_the_token_limit_is_checked_control(self) -> None:
        entry = "x" * 246 + "/AGENTS.md"
        self.assertEqual(len(entry), 256)
        self.write("AGENTS.md", ROOT_DOC.format(rows=f"| `{entry}` | x |\n"))
        result = self.lint(self.root)
        self.assertEqual(result.errors, [f"AGENTS.md: index entry {entry} does not exist"])

    # e. broken-long-token-index
    def test_i505_broken_long_token_index_lints_in_under_a_second(self) -> None:
        self.write("AGENTS.md", ROOT_DOC.format(rows="x" * 200_000 + "\n" + "a/" * 100_000 + "\n"))
        probe = ("import json, sys, time\nsys.path.insert(0, sys.argv[1])\nimport dox_lint\nstart = time.monotonic()\n"
                 "result = dox_lint.lint(sys.argv[2])\nprint(json.dumps({'ok': result.ok, 'seconds': time.monotonic() - start}))\n")
        try:
            proc = subprocess.run([sys.executable, "-B", "-c", probe, str(REPO / "scripts"), str(self.root)],  # nosec B603: list argv and no shell  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
                                  capture_output=True, text=True, timeout=30, check=False)
        except subprocess.TimeoutExpired:
            self.fail("lint of a long-token index did not finish in 30 s")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        measured = json.loads(proc.stdout.strip().splitlines()[-1])
        print(f"i505 case e: lint took {measured['seconds']:.4f} s", file=sys.stderr)
        self.assertTrue(measured["ok"], measured)
        self.assertLess(measured["seconds"], 1.0, measured)

    # f. crash
    def test_i505_a_crash_in_lint_is_one_dox_fail_line(self) -> None:
        out = io.StringIO()
        with mock.patch.object(self.dox_lint, "lint", side_effect=RuntimeError("boom")), contextlib.redirect_stdout(out):
            code = self.dox_lint.main([str(self.root)])
        self.assertEqual(code, 1)
        self.assertEqual(out.getvalue().splitlines(), ["DOX FAIL: lint error: RuntimeError: boom", "DOX FAIL"])
    def test_i505_repeated_dot_slash_prefixes_are_all_removed(self) -> None:
        self.write("AGENTS.md", ROOT_DOC.format(rows="| `././api/AGENTS.md` | x |\n| `././ghost/AGENTS.md` | x |\n"))
        self.write("api/AGENTS.md", CHILD.format(name="api"))
        result = self.lint(self.root)
        self.assertEqual(result.errors, ["AGENTS.md: index entry ghost/AGENTS.md does not exist"])

    def test_i505_each_markdown_separator_splits_entries_control(self) -> None:
        # Each shape is split only by the separator it names; without it the token is no whole entry and the child is not listed.
        shapes = {"brackets": "[brackets/AGENTS.md]", "parens": "(parens/AGENTS.md)", "double": '"double/AGENTS.md"',
                  "single": "'single/AGENTS.md'", "comma": "comma/AGENTS.md,x", "semicolon": "semicolon/AGENTS.md;x",
                  "star": "*star/AGENTS.md*", "angle": "<angle/AGENTS.md>", "pipe": "|pipe/AGENTS.md|", "tick": "`tick/AGENTS.md`"}
        self.write("AGENTS.md", ROOT_DOC.format(rows="".join(f"- {shape}\n" for shape in shapes.values())))
        for name in shapes:
            self.write(f"{name}/AGENTS.md", CHILD.format(name=name))
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)

    def test_i505_a_non_utf8_doc_is_still_linted_after_its_error(self) -> None:
        # The replacement read keeps the text, so the doc's own sections and its index are still judged.
        self.nested("| `api/AGENTS.md` | x |\n", "| `v1/AGENTS.md` | x |\n")
        doc = self.root / "api" / "AGENTS.md"
        doc.write_bytes(doc.read_bytes().replace(b"## Purpose\n", b"## Purpose\n\nbad \xff\xfe bytes\n").replace(b"## Verification\n", b""))
        result = self.lint(self.root)
        self.assertEqual(len(result.errors), 2, result.errors)
        self.assertTrue(result.errors[0].startswith("api/AGENTS.md: not valid UTF-8"), result.errors)
        self.assertEqual(result.errors[1], "api/AGENTS.md: missing section '## Verification'")

    def test_i505_the_token_limit_applies_before_cleanup(self) -> None:
        # 257 raw characters that clean up to 256: the raw length decides, so both are skipped.
        trailing = "x" * 246 + "/AGENTS.md."
        prefixed = "./" + "y" * 245 + "/AGENTS.md"
        self.assertEqual((len(trailing), len(prefixed)), (257, 257))
        self.write("AGENTS.md", ROOT_DOC.format(rows=f"- {trailing}\n- {prefixed}\n"))
        result = self.lint(self.root)
        self.assertTrue(result.ok, result.errors)


if __name__ == "__main__":
    unittest.main()
