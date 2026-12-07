"""Issue 1168: the stage name is a setting whose default is `direct`.

`scripts/lib/aws_target.py` holds the rule the CDK app holds (infra/lib/config.ts `resolveStageName`): `HAMH_STAGE_NAME` or `--stage` names the
stage, unset or empty is `direct`, and a name is a lowercase letter followed by at most 10 lowercase letters or digits, other than `live` and
`drill`. deploy.sh and teardown.sh take such a name; the accounts readers give a stage the account file names no AZs for the AZs of `direct`.
A teardown of one stage in a fake account that holds two stages leaves every resource of the other stage where it was.
"""

from __future__ import annotations

import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(REPO / "scripts" / "lib"))
sys.path.insert(0, str(HERE))
import aws_target  # noqa: E402
import deploy  # noqa: E402
import teardown  # noqa: E402
import test_teardown as tt  # noqa: E402

CONFIG_TS = (REPO / "infra" / "lib" / "config.ts").read_text()


class Resolver(unittest.TestCase):
    def test_unset_empty_or_blank_is_direct(self) -> None:
        self.assertEqual(aws_target.DEFAULT_STAGE, "direct")
        for env in ({}, {"HAMH_STAGE_NAME": ""}, {"HAMH_STAGE_NAME": "  "}):
            self.assertEqual(aws_target.stage_name(None, env), "direct", env)

    def test_the_variable_or_the_flag_names_the_stage(self) -> None:
        self.assertEqual(aws_target.stage_name(None, {"HAMH_STAGE_NAME": " qa2 "}), "qa2")
        self.assertEqual(aws_target.stage_name("qa2", {}), "qa2")
        self.assertEqual(aws_target.stage_name("qa2", {"HAMH_STAGE_NAME": "qa2"}), "qa2")
        with self.assertRaisesRegex(aws_target.TargetError, "HAMH_STAGE_NAME"):
            aws_target.stage_name("qa2", {"HAMH_STAGE_NAME": "direct"})

    def test_a_word_that_is_no_stage_name_is_refused(self) -> None:
        for word in ("QA", "2qa", "qa-2", "qa_2", "abcdefghijkl", "live", "drill", "q a"):
            with self.subTest(word=word), self.assertRaisesRegex(aws_target.TargetError, "stage name"):
                aws_target.stage_name(word, {})

    def test_the_rule_is_the_cdk_apps(self) -> None:
        self.assertIn(f"export const STAGE_NAME_PATTERN = /{aws_target.STAGE_NAME.pattern}/;", CONFIG_TS)
        self.assertIn('export const DEFAULT_STAGE = { stage: "direct", prefix: "hamh-direct" } as const;', CONFIG_TS)
        self.assertIn(f"EARLIER_STAGE_NAMES: readonly string[] = {json.dumps(list(aws_target.EARLIER_STAGES))};", CONFIG_TS)

    def test_a_stage_without_azs_of_its_own_takes_the_azs_of_direct(self) -> None:
        t = aws_target.Target(account="111111111111", region="us-east-1", profile="p", role="active",
                              azs={"direct": ["us-east-1b"], "qa3": ["us-east-1c"]}, az_ids={"direct": ["use1-az1"], "qa3": ["use1-az2"]},
                              invocation_logging="read-only")
        self.assertEqual(aws_target.stage_azs(t, "qa2"), (["us-east-1b"], ["use1-az1"]))
        self.assertEqual(aws_target.stage_azs(t, "qa3"), (["us-east-1c"], ["use1-az2"]))
        self.assertEqual(aws_target.field(t, "azs.qa2"), "us-east-1b")
        self.assertEqual(aws_target.field(t, "azIds.qa3"), "use1-az2")


class AccountsFile(unittest.TestCase):
    def test_an_entry_may_name_the_azs_of_another_stage(self) -> None:
        doc = json.loads((HERE / "fixtures" / "accounts-three.json").read_text())
        entry = next(e for e in doc["accounts"] if e["role"] == "active")
        entry["azs"]["qa2"] = list(entry["azs"]["direct"])
        entry["azIds"]["qa2"] = list(entry["azIds"]["direct"])
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "accounts.json"
            p.write_text(json.dumps(doc))
            t = next(t for t in aws_target.load(p) if t.role == "active")
        self.assertEqual(t.azs["qa2"], entry["azs"]["direct"])


class DeployAndTeardownTakeTheName(unittest.TestCase):
    def test_deploy_takes_another_stage_name_and_derives_its_names(self) -> None:
        d = deploy.Deployer("qa2")
        self.assertEqual((d.stage, d.prefix), ("qa2", "hamh-qa2"))
        self.assertEqual(d.bucket, f"hamh-qa2-harness-{d.account}")
        self.assertEqual(deploy.LOCK_PARAM.format(stage=d.stage), "/hamh/qa2/deploy-lock")
        self.assertEqual(d.env["HAMH_STAGE_NAME"], "qa2")

    def test_deploy_main_refuses_a_bad_name_and_two_names(self) -> None:
        err = io.StringIO()
        with redirect_stderr(err):
            self.assertEqual(deploy.main(["--stage", "qa-2"]), 2)
        self.assertIn("stage name", err.getvalue())
        with redirect_stderr(io.StringIO()), mock.patch.dict("os.environ", {"HAMH_STAGE_NAME": "qa3"}):
            self.assertEqual(deploy.main(["--stage", "qa2"]), 2)

    def test_teardown_derives_every_name_from_the_stage(self) -> None:
        t = teardown.Teardown("qa2", e2e_only=False, dry_run=True)
        self.assertEqual((t.p, t.u, t.ssm, t.secret_root), ("hamh-qa2", "hamh_qa2", "/hamh/qa2", "hamh/qa2/"))
        self.assertEqual(t.bucket, f"hamh-qa2-harness-{t.account}")


def key(r: dict) -> str:
    return json.dumps({k: r.get(k) for k in ("type", "region", "name", "id", "arn")}, sort_keys=True)


class TwoStagesInOneAccount(tt.TeardownCase):
    """A fake account with stage direct and stage qa2 deployed side by side: tearing qa2 down leaves every resource of direct where it was."""

    STAGE = "qa2"
    OTHER = "direct"

    def setUp(self) -> None:
        super().setUp()
        qa, direct = tt.deployed(self.STAGE), tt.deployed(self.OTHER)
        # The foreign resources of the world are in both copies: keep one of each. The network of direct gets ids of its own.
        seen = {key(r) for r in qa["resources"]}
        extra = []
        for r in direct["resources"]:
            if r["type"] in ("vpc", "nat", "eip", "vpce") and r.get("stack"):
                r["id"], r["arn"] = r["id"] + "-other", r["arn"] + "-other"
            if r.get("vpc") == "vpc-stage" and r.get("stack"):
                r["vpc"] = "vpc-stage-other"  # the network of the other stage is in its own VPC
            if key(r) not in seen:
                extra.append(r)
        self.direct_keys = {key(r) for r in extra}
        qa["resources"] += extra
        qa["stacks"].update(direct["stacks"])
        self.put(qa)

    def direct_view(self, state: dict) -> tuple[list[str], dict]:
        left = sorted(json.dumps(r, sort_keys=True) for r in state["resources"] if key(r) in self.direct_keys)
        return left, {n: s for n, s in state["stacks"].items() if n.startswith(f"hamh-{self.OTHER}-")}

    def test_a_teardown_of_qa2_leaves_stage_direct_untouched(self) -> None:
        before = self.direct_view(self.get())
        self.assertGreater(len(before[0]), 30)
        self.assertEqual(len(before[1]), 10)
        proc = self.full()
        self.assertRegex(self.last(proc), rf"^TEARDOWN-INVENTORY 0 resources stage={self.STAGE} kms-pending=\d+$", proc.stdout[-3000:] + proc.stderr)
        after = self.get()
        self.assertEqual({n for n in after["stacks"] if n.startswith(f"hamh-{self.STAGE}-")}, set())
        self.assertEqual(self.direct_view(after), before)
        self.assertTrue(self.destroys())
        self.assertTrue(all(d.startswith(f"hamh-{self.STAGE}-") for d in self.destroys()), self.destroys())
        other = self.OTHER
        for c in self.writes():
            text = " ".join(c["args"])
            self.assertNotRegex(text, rf"hamh[-_/]{other}([-_/ ]|$)|stage={other}\b", text)


class TwoStagesWhoseNamesShareABeginning(TwoStagesInOneAccount):
    """Stage qa and stage qa2: the name of one begins with the name of the other. The teardown of qa leaves every resource of qa2, the log groups AgentCore
    makes for the runtimes of qa2 (untagged, found by their name only) among them."""

    STAGE = "qa"
    OTHER = "qa2"


if __name__ == "__main__":
    unittest.main()


