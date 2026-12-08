"""Issue 1189: `./setup.sh --status` and `./setup.sh --doctor` name the research provider of the stage and say plainly when no Tavily key is stored.

A stage searches through the provider its research Lambda chooses: the default `auto` searches with Tavily when the stage's key secret holds a key and with
AgentCore Web Search when it holds none, and AgentCore Web Search cannot fetch a page (`ham-research fetch` answers `disabled`). Before this change neither
command said a word about it, so a stage without a key looked like a stage with one. Both now ask the research Lambda the operator's key-state question (the
event of fixtures/research/key-state-event.json, sent with `aws lambda invoke`, the call `scripts/research-key-put.py --rotate` makes). The answer names the
provider a search would use now and, only when a key is held, a Secrets Manager version id; it never holds the key. These cases pin:

- no key stored: status prints a `research:` line and doctor a `WARN research` line that say that search goes to AgentCore Web Search, that page fetch is
  off, and the command that stores a key; the exit code is the one the stage gives without the line (`NoKeyCase`);
- a key stored: the line names Tavily and says that page fetch is on; doctor's line is a PASS; the version id is never printed (`KeyCase`);
- the call is that one invoke of the stage's research function with the key-state event, and no Secrets Manager call and no change is made (`CallCase`);
- a route that cannot be asked, or that predates the question, is named on the line and changes no exit code; a stage that is not deployed asks nothing
  (`UnreadCase`).

The cases run the real setup.sh against the stand-in AWS CLI (setup_fake_aws.py; scenario key `research_key_state`).
"""

from __future__ import annotations

import json
import unittest
from pathlib import Path

from setup_full_support import FullBase

REPO = Path(__file__).resolve().parents[2]
EVENT = json.loads((REPO / "fixtures" / "research" / "key-state-event.json").read_text())
FUNCTION = "hamh-direct-research-api"
VERSION = "a1b2c3d4-0000-4000-8000-00000000abcd"
STORE = "python3 scripts/research-key-put.py --stage direct"
STATUS = ("--status", "--profile", "work", "--region", "us-east-1")
DOCTOR = ("--doctor", "--profile", "work", "--region", "us-east-1")
DENIED = "An error occurred (AccessDeniedException) when calling the Invoke operation: User is not authorized to perform: lambda:InvokeFunction"
NO_KEY_WORDS = ("no Tavily key is stored", "search goes to AgentCore Web Search", "page fetch is off", STORE)


class ResearchBase(FullBase):
    def stage(self, **more) -> None:
        self.set_scenario(stage_deployed=True, bootstrap_present=True, **more)

    def line(self, out: str, start: str) -> str:
        found = [ln for ln in out.splitlines() if ln.startswith(start)]
        self.assertEqual(len(found), 1, f"one line that starts with {start!r}:\n{out}")
        return found[0]

    def invokes(self) -> list:
        return [c for c in self.normalized_calls() if c[:2] == ["lambda", "invoke"]]


class NoKeyCase(ResearchBase):
    def test_status_says_that_no_key_is_stored_and_names_the_command_that_stores_one(self) -> None:
        self.stage(research_key_state={"provider": "agentcore"})
        p = self.run_full(*STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        line = self.line(p.stdout, "  research: ")
        for words in NO_KEY_WORDS:
            self.assertIn(words, line)

    def test_doctor_warns_with_the_same_words_and_adds_no_failure(self) -> None:
        self.stage(research_key_state={"provider": "agentcore"})
        p = self.run_full(*DOCTOR)
        line = self.line(p.stdout, "WARN research ")
        for words in NO_KEY_WORDS:
            self.assertIn(words, line)
        self.assertNotIn("FAIL research", p.stdout)


class KeyCase(ResearchBase):
    def test_status_names_tavily_and_never_the_version_id(self) -> None:
        self.stage(research_key_state={"provider": "tavily", "versionId": VERSION})
        p = self.run_full(*STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        line = self.line(p.stdout, "  research: ")
        self.assertIn("a Tavily key is stored", line)
        self.assertIn("page fetch is on", line)
        self.assertNotIn("no Tavily key", line)
        self.assertNotIn(VERSION, p.stdout + p.stderr)

    def test_doctor_passes_the_research_check(self) -> None:
        self.stage(research_key_state={"provider": "tavily", "versionId": VERSION})
        p = self.run_full(*DOCTOR)
        self.assertIn("a Tavily key is stored", self.line(p.stdout, "PASS research "))
        self.assertNotIn(VERSION, p.stdout + p.stderr)


class CallCase(ResearchBase):
    def test_the_one_call_is_the_key_state_question_to_the_research_function(self) -> None:
        self.stage(research_key_state={"provider": "agentcore"})
        before = len(self.mutations())
        self.run_full(*STATUS)
        calls = self.invokes()
        self.assertEqual(len(calls), 1, calls)
        c = calls[0]
        self.assertEqual(c[c.index("--function-name") + 1], FUNCTION)
        self.assertEqual(json.loads(c[c.index("--payload") + 1]), EVENT)
        self.assertEqual([x for x in self.normalized_calls() if x[:1] == ["secretsmanager"]], [])
        self.assertEqual(len(self.mutations()), before, "status changes nothing")


class UnreadCase(ResearchBase):
    def test_a_route_that_cannot_be_asked_is_named_and_changes_no_exit_code(self) -> None:
        self.stage(research_key_state={"provider": "agentcore"}, faults=[{"match": "lambda invoke", "exit": 254, "stderr": DENIED}])
        p = self.run_full(*STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        line = self.line(p.stdout, "  research: ")
        self.assertIn("could not ask the research route", line)
        self.assertIn("AccessDeniedException", line)
        d = self.run_full(*DOCTOR)
        self.assertIn("could not ask the research route", self.line(d.stdout, "WARN research "))

    def test_a_route_that_predates_the_question_is_named(self) -> None:
        self.stage(research_key_state="not_found")
        p = self.run_full(*STATUS)
        self.assertEqual(p.returncode, 0, self.out(p))
        line = self.line(p.stdout, "  research: ")
        self.assertIn("does not answer the key-state question", line)
        self.assertIn(f"{STORE} --check", line)

    def test_a_stage_that_is_not_deployed_asks_nothing(self) -> None:
        p = self.run_full(*STATUS)
        self.assertNotIn("research:", p.stdout)
        self.assertEqual(self.invokes(), [])


class HelpCase(ResearchBase):
    def test_the_help_of_status_and_doctor_names_research(self) -> None:
        p = self.run_full("--help")
        for opt in ("--status", "--doctor"):
            line = next((ln for ln in p.stdout.splitlines() if ln.strip().startswith(opt + " ")), "")
            self.assertIn("research", line, f"{opt}: {line!r}\n{p.stdout}")


if __name__ == "__main__":
    unittest.main()

