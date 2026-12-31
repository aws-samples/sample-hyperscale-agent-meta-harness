"""The purposes of the utility model are one list of words in every place that reads them.

The Rust build (`UtilityPurpose::as_str` in crates/ham-core/src/utility.rs) names them. The CDK app (infra/lib/config.ts), the deploy tool
(scripts/lib/deploy.py) and the pattern of the stage setting HAMH_UTILITY_PURPOSES (scripts/lib/stage-settings.tsv) each hold the same words;
a word that one of them lacks would be refused at a deploy or dropped from a kept setting.
"""

from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(REPO / "scripts" / "lib"))
import deploy  # noqa: E402

WORDS = ["run-name", "run-tags", "prompt-help", "tag-synonyms"]

ROW = "us.example.small-model-1"
RECORDS_ALL = {
    "run-tags": {"smokeRecordId": "s6:fixture/smoke-utility-tags-fixture.json", "smokedAt": "2026-11-30T00:00:00Z"},
    "prompt-help": {"smokeRecordId": "s6:fixture/smoke-utility-prompt-help-fixture.json", "smokedAt": "2026-11-30T00:00:00Z"},
}


def deployer_with(purposes: dict) -> "deploy.Deployer":
    """The deploy tool's own object over a catalog of one row that holds `purposes`. Nothing else of it is set up: the two functions under
    test read the catalog and their arguments only."""
    d = object.__new__(deploy.Deployer)
    d._catalog = {"default": ROW, "models": [{"id": ROW, "alias": "small", "region": "us-east-1", "purposes": purposes}]}
    d.region = "us-east-1"
    return d


def rust_words() -> list[str]:
    text = (REPO / "crates" / "ham-core" / "src" / "utility.rs").read_text(encoding="utf-8")
    return re.findall(r'UtilityPurpose::\w+ => "([a-z-]+)"', text)


def infra_words() -> list[str]:
    text = (REPO / "infra" / "lib" / "config.ts").read_text(encoding="utf-8")
    found = re.search(r"export const UTILITY_PURPOSE_WORDS = \[([^\]]*)\] as const;", text)
    assert found is not None, "infra/lib/config.ts holds UTILITY_PURPOSE_WORDS"
    return re.findall(r'"([a-z-]+)"', found.group(1))


def setting_pattern() -> str:
    rows = (REPO / "scripts" / "lib" / "stage-settings.tsv").read_text(encoding="utf-8").splitlines()
    mine = [r for r in rows if r.startswith("HAMH_UTILITY_PURPOSES|")]
    assert len(mine) == 1, "one row for HAMH_UTILITY_PURPOSES"
    # NAME|KEPT|CHANGE|PATTERN|NOTE: the pattern holds bars of its own, the note holds none.
    pattern, _note = mine[0].split("|", 3)[3].rsplit("|", 1)
    return pattern


class ThePurposeWordsAreOneList(unittest.TestCase):
    def test_b668_the_rust_build_names_four_purposes(self) -> None:
        self.assertEqual(rust_words(), WORDS)

    def test_b668_the_cdk_app_and_the_deploy_tool_hold_the_words_of_the_rust_build_in_its_order(self) -> None:
        self.assertEqual(infra_words(), rust_words())
        # Issue 762: the switch of risk scoring is no purpose of the build; the deploy tool lists it last, as the CDK app resolves it.
        self.assertEqual(list(deploy.UTILITY_PURPOSE_WORDS), rust_words() + ["risk-score"])

    def test_b668_the_pattern_of_the_stage_setting_takes_every_purpose_word_and_no_other(self) -> None:
        pattern = re.compile(setting_pattern())
        for word in rust_words() + ["risk-score"]:
            for value in (word, word.upper(), word.title(), f"run-name , {word}", f"{word},run-tags"):
                self.assertIsNotNone(pattern.fullmatch(value), value)
        for value in ("prompt_help", "prompt-helps", "prompthelp", "help", "run-summary", "prompt-help,", ",prompt-help", "prompt-help run-name", ""):
            self.assertIsNone(pattern.fullmatch(value), value)

    def test_b668_a_kept_setting_keeps_prompt_help_in_catalog_order(self) -> None:
        # What a list an operator chose comes to, by the deploy tool's own `effective`: the words it knows, in the order of the build,
        # whatever their case and order.
        d = deployer_with(RECORDS_ALL)
        self.assertEqual(d.effective("HAMH_UTILITY_PURPOSES", " Prompt-Help , run-name ", ROW), "run-name,prompt-help")
        self.assertEqual(d.effective("HAMH_UTILITY_PURPOSES", "PROMPT-HELP", ROW), "prompt-help")
        self.assertEqual(d.effective("HAMH_UTILITY_PURPOSES", "prompt-help,run-tags,run-name", ROW), "run-name,run-tags,prompt-help")
        self.assertEqual(d.effective("HAMH_UTILITY_PURPOSES", "prompt-help", "off"), "off")
        self.assertEqual(d.effective("HAMH_UTILITY_PURPOSES", "off", ROW), "off")

    def test_b668_the_default_names_prompt_help_exactly_when_the_row_holds_its_record(self) -> None:
        # The deploy tool's own `utility_purposes_of`, and `effective` for the default.
        held = deployer_with(RECORDS_ALL)
        self.assertEqual(held.utility_purposes_of(ROW), "run-name,run-tags,prompt-help")
        self.assertEqual(held.effective("HAMH_UTILITY_PURPOSES", "default", ROW), "run-name,run-tags,prompt-help")
        self.assertEqual(held.effective("HAMH_UTILITY_PURPOSES", None, ROW), "run-name,run-tags,prompt-help")
        without = deployer_with({"run-tags": RECORDS_ALL["run-tags"]})
        self.assertEqual(without.utility_purposes_of(ROW), "run-name,run-tags")
        self.assertEqual(without.effective("HAMH_UTILITY_PURPOSES", "default", ROW), "run-name,run-tags")
        blank = deployer_with({**RECORDS_ALL, "prompt-help": {"smokeRecordId": " ", "smokedAt": "2026-11-30T00:00:00Z"}})
        self.assertEqual(blank.utility_purposes_of(ROW), "run-name,run-tags")
        only = deployer_with({"prompt-help": RECORDS_ALL["prompt-help"]})
        self.assertEqual(only.utility_purposes_of(ROW), "run-name,prompt-help")
        self.assertEqual(held.utility_purposes_of("off"), "off")

        # The shipped catalog: the default of a stage names a word exactly when its row holds the record, risk scoring last.
        shipped = object.__new__(deploy.Deployer)
        shipped.root = REPO
        catalog = shipped.utility_catalog()
        row = shipped.utility_row(str(catalog["default"]))
        self.assertIn("risk-score", row["purposes"], "TRIGGER PRESENT")
        self.assertEqual(shipped.utility_purposes_of(row["id"]).split(","), [w for w in [*WORDS, "risk-score"] if w == "run-name" or w in row["purposes"]])


if __name__ == "__main__":
    unittest.main()
