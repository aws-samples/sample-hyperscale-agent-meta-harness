"""Issue 1168 review, finding 1: a stage name may not be the first word of a name that is no stage's.

Every copy of the rule refuses these words with one message that names the word:

- (a) the repository's templates, scripts and tools are read for every hamh-<word>-, hamh_<word>_ and /hamh/<word>/ name they create; each word other
  than direct is refused as a stage name, and the shared case table lists it;
- (b) every copy of the rule (aws_target, the three shell scripts and the bucket check of setup's teardown) refuses the reserved words of the case table
  `scripts/tests/fixtures/stage-name-cases.json` and accepts qa2 (infra/test/stage-name-reserved.test.ts and crates/harness-protocol/tests/stage_name_reserved.rs
  read the same table);
- (c) `teardown.sh --stage setup` is refused before any AWS call.
"""

from __future__ import annotations

import json
import re
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(REPO / "scripts" / "lib"))
sys.path.insert(0, str(HERE))
import aws_target  # noqa: E402
import setup_full_support as sfs  # noqa: E402
import test_codebuild_run as cbr  # noqa: E402
import test_setup_runner_build as rb  # noqa: E402
import test_setup_runner_empty_bucket as eb  # noqa: E402
import test_teardown as tt  # noqa: E402

CASES = json.loads((HERE / "fixtures" / "stage-name-cases.json").read_text())
RESERVED: list[str] = CASES["reserved"]
ACCEPT: list[str] = CASES["accept"]
FIVE = ["setup", "build", "fleet", "dev", "e2e"]  # the words the review names


def setUpModule() -> None:
    cbr.setUpModule()  # the mirror tree and the account file of the codebuild-run cases


def tearDownModule() -> None:
    cbr.tearDownModule()


def message(word: str) -> str:
    return CASES["message"].format(word=word)


# The files that create names: the templates, scripts, tools and sources of the product. Tests, fixtures and documents only name them.
SKIP_PARTS = {"tests", "test", "fixtures", "docs", ".ham", ".git", "node_modules", "target"}
# The denylist of internal names. It is spelt from its parts because a kept test that names a file the public export leaves out is
# left out with it; the public tree does not hold the denylist, so there the skip below changes nothing.
INTERNAL_NAMES = Path("scripts", "internal_names").with_suffix(".py").as_posix()
NAME = re.compile(r"(?:hamh[-_]([a-z][a-z0-9]*)[-_]|/hamh/([a-z][a-z0-9]*)/)")


def created_words() -> dict[str, str]:
    """Each first word of a hamh-<word>-, hamh_<word>_ or /hamh/<word>/ name in the repository's own sources, with one file that names it."""
    found: dict[str, str] = {}
    for p in sorted(REPO.rglob("*")):
        rel = p.relative_to(REPO)
        if SKIP_PARTS & set(rel.parts) or not p.is_file() or p.suffix == ".md":
            continue
        if rel.as_posix() == INTERNAL_NAMES:
            continue
        try:
            text = p.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError):
            continue
        for m in NAME.finditer(text):
            found.setdefault(m.group(1) or m.group(2), str(rel))
    return found


class TheReservedWordsAreFoundInTheRepository(unittest.TestCase):
    def test_no_word_the_repository_creates_a_name_with_is_a_stage_name(self) -> None:
        words = created_words()
        # The public export leaves out the sources of some of these names; a tree without the denylist is that
        # export, and there only the words found are held to the rule.
        for must in FIVE if (REPO / INTERNAL_NAMES).is_file() else ():
            self.assertIn(must, words)
        accepted = []
        for word, where in sorted(words.items()):
            if word == aws_target.DEFAULT_STAGE:
                continue
            try:
                aws_target.stage_name(word, {})
                accepted.append(f"{word} ({where})")
            except aws_target.TargetError:
                pass
        self.assertEqual(accepted, [], "words of names that are no stage's, accepted as a stage name")

    def test_the_case_table_lists_every_word_found(self) -> None:
        words = set(created_words()) - {aws_target.DEFAULT_STAGE, *aws_target.EARLIER_STAGES}
        self.assertEqual(sorted(words - set(RESERVED)), [], "add each word to scripts/tests/fixtures/stage-name-cases.json reserved")

    def test_the_python_list_is_the_case_table(self) -> None:
        self.assertEqual(list(getattr(aws_target, "RESERVED_STAGE_WORDS", ())), RESERVED)

    def test_the_word_scan_does_not_read_the_list_of_internal_names(self) -> None:
        self.assertEqual(sorted(w for w, where in created_words().items() if where == INTERNAL_NAMES), [])

    def test_each_reserved_word_is_found_in_the_sources(self) -> None:
        # The public export leaves out the denylist and the sources of several names, so there a reserved word
        # can have no source left; the rule holds for the full tree only.
        if not (REPO / INTERNAL_NAMES).is_file():
            self.skipTest("a tree without the denylist is the public export, which leaves out the sources of several names")
        self.assertEqual(sorted(set(RESERVED) - set(created_words())), [], "a reserved word that no source creates a name with")

    def test_the_documents_list_the_reserved_words_of_the_case_table(self) -> None:
        # The architecture and operating pages list the reserved words in one sentence each; a page the tree does not hold (the public export leaves
        # both out) is skipped. Each such sentence holds the words of the case table, no more and no fewer.
        seen = 0
        for page in (Path("docs", "architecture").with_suffix(".md"), Path("docs", "operating").with_suffix(".md")):
            path = REPO / page
            if not path.is_file():
                continue
            for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
                words = re.findall(r"`([a-z][a-z0-9]{0,10})`", line)
                if "reserved word" not in line or not set(FIVE) <= set(words):
                    continue
                seen += 1
                with self.subTest(page=str(page), line=n):
                    self.assertEqual(sorted(set(RESERVED) - set(words)), [], "a reserved word the page does not list")
                    self.assertEqual(sorted(set(words) - set(RESERVED)), [], "a word the page lists that the case table does not reserve")
        if not seen:
            self.skipTest("no page of this tree lists the reserved words")

    def test_each_shell_copy_lists_the_words_of_the_case_table(self) -> None:
        # The behaviour cases below run the reserved words of the table only, so a word a shell list still holds after the table dropped it would pass them;
        # the case lists themselves are held to the table here.
        lists = {
            "setup.sh": (r"^\s*(a5\|a7\|[a-z0-9|]+)\)", set()),
            "scripts/codebuild-run.sh": (r'case "\$1" in (a5\|a7\|[a-z0-9|]+)\)', set()),
            "scripts/setup/runner-build.sh": (r"case \$STAGE in (a5\|a7\|[a-z0-9|]+)\)", set()),
        }
        for rel, (rx, extra) in lists.items():
            with self.subTest(file=rel):
                found = re.findall(rx, (REPO / rel).read_text(encoding="utf-8"), re.M)
                self.assertEqual(len(found), 1, f"{rel}: one case list of the reserved words")
                self.assertEqual(sorted(set(found[0].split("|")) | extra), sorted(RESERVED))
        rel = "scripts/setup/empty-bucket.sh"
        with self.subTest(file=rel):
            text = (REPO / rel).read_text(encoding="utf-8")
            # The branch before the list takes setup buckets and the earlier names (hamh-live-*, hamh-drill-*, hamh-setup-*); the list follows it.
            block = text[text.index('"$_w"-live-*|"$_w"-drill-*|"$_w"-setup-*) ;;'):]
            block = block[:block.index(") ;;", block.index("RESERVED_STAGE_WORDS): no stage bucket"))]
            words = set(re.findall(r'"\$_w"-([a-z0-9]+)-\*', block)) - set(CASES["earlier"])
            self.assertEqual(sorted(words), sorted(RESERVED))


class PythonCopy(unittest.TestCase):
    def test_each_reserved_word_is_refused_with_the_message_and_qa2_is_accepted(self) -> None:
        for word in RESERVED:
            for flag, env in ((word, {}), (None, {"HAMH_STAGE_NAME": word})):
                with self.subTest(word=word, flag=flag):
                    with self.assertRaises(aws_target.TargetError) as cm:
                        aws_target.stage_name(flag, env)
                    self.assertIn(message(word), str(cm.exception))
        for word in ACCEPT:
            self.assertEqual(aws_target.stage_name(word, {}), word)
        for word in CASES["malformed"] + CASES["earlier"]:
            with self.subTest(word=word), self.assertRaises(aws_target.TargetError):
                aws_target.stage_name(word, {})


class CodebuildRunCopy(cbr.CodebuildRunBase):
    def test_each_reserved_word_is_usage_before_any_call_and_qa2_builds(self) -> None:
        for word in RESERVED:
            proc = self.run_cb("--buildspec", "images/build.yml", "--stage", word)
            self.assertEqual(proc.returncode, 2, word)
            self.assertIn(message(word), proc.stderr, word)
        self.assertFalse(self.log.exists(), "no AWS call")
        proc = self.run_cb("--buildspec", "images/build.yml", "--stage", "qa2")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)


class RunnerBuildCopy(rb.Base):
    def test_each_reserved_word_fails_the_inputs_and_deploys_nothing(self) -> None:
        for word in RESERVED:
            with self.subTest(word=word):
                rig = self.rig()
                proc = rig.run(SETUP_STAGE=word)
                self.assertFails(proc, rig, "inputs", message(word))
                self.assertEqual(rig.calls("deploy"), [], word)


class SetupCopy(sfs.FullBase):
    def test_each_reserved_word_is_a_usage_error_before_any_call_and_qa2_plans(self) -> None:
        for word in RESERVED:
            with self.subTest(word=word):
                p = self.run_full("--full", "--profile", "work", "--region", "us-east-1", "--stage", word, "--dry-run")
                self.assertEqual(p.returncode, 2, self.out(p))
                self.assertIn(message(word), p.stderr)
                self.assertEqual(self.mutations(), [])
        p = self.run_full("--full", "--profile", "work", "--region", "us-east-1", "--stage", "qa2", "--dry-run")
        self.assertEqual(p.returncode, 0, self.out(p))


class EmptyBucketCopy(unittest.TestCase):
    def test_a_bucket_named_for_a_reserved_word_is_no_stage_bucket(self) -> None:
        for word in RESERVED:
            for kind in ("harness", "gomod"):
                name = f"hamh-{word}-{kind}-{eb.ACCOUNT}"
                rig = eb.Rig(self)
                proc = rig.run(name, AWS_REGION="us-east-1")
                self.assertEqual(proc.returncode, 2, f"{name}: {proc.stdout}{proc.stderr}")
                self.assertEqual(rig.all_calls(), [], name)
        rig = eb.Rig(self)
        proc = rig.run(f"hamh-qa2-harness-{eb.ACCOUNT}", AWS_REGION="us-east-1")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)


class TeardownRefusesAReservedWord(tt.TeardownCase):
    def test_teardown_of_stage_setup_is_refused_before_any_aws_call(self) -> None:
        for word in FIVE:
            for args, env in ((("--stage", word, "--yes"), {}), (("--yes",), {"HAMH_STAGE_NAME": word})):
                with self.subTest(word=word, args=args):
                    proc = self.run_teardown(*args, **env)
                    self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                    self.assertIn(message(word), proc.stderr)
                    self.assertEqual(self.log(), [], "no AWS call")
                    self.assertEqual(self.log("node"), [], "no cdk call")


if __name__ == "__main__":
    unittest.main()
