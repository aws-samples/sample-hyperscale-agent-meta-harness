"""The pass on: a dry run makes no changing call, driven without a terminal against the stand-in AWS CLI.

`./setup.sh --dry-run` promises that it creates and writes nothing and that AWS is only read (the line of `--dry-run` in `./setup.sh --help` and
the row of `--dry-run` in the options table of README.md). `./setup.sh --full --dry-run` on a deployed stage broke the promise in three ways:

- a runner that an earlier setup left was removed: the run took the deploy lock, emptied the runner's bucket and deleted the runner stack under
  the line `DRY RUN: nothing is written`;
- a runner stack in ROLLBACK_COMPLETE that names no bucket and carries setup's tag was deleted, the delete that added;
- the receipt's word `retained` was cleared and the receipt rewritten, the clearing that added.

In a dry run nothing is marked for removal now. The run says what a run without `--dry-run` does and makes no changing call, the deploy lock is
not taken, the stack and the bucket stand and the receipt is byte for byte as it was (`LeftRunnerCase`, `RolledBackCase`, `ReceiptCase`). Each
of these cases then makes the same run without `--dry-run` on the same stage, which removes the runner, deletes the stack or clears the word:
that is the proof that the dry run stood before a real change.

Every other route of setup that previews is held to the same rule by the record of calls (`DeployedRoutesCase`, `UpdateRoutesCase`,
`FreshRoutesCase`, `KeptClientRoutesCase`): `--full --dry-run` with and without `--keep-runner`, on both routes, on a stage that is deployed and
on one that is not; `--full --preflight-only`; `--update --dry-run` and `--update --preflight-only`, with and without a client that an earlier
update kept; `--teardown --dry-run`; and the client-only dry run. There is no option `--local`: the local route is `--build-on local`.

What a changing call is (`changes`): every call of the stand-in's record that is not a read. A read is `aws --version`, an operation whose
name begins with describe-, list-, get-, head-, batch-get-, wait or validate-, a request for the form of a command (`--generate-cli-skeleton`,
which calls no service) and an `s3 cp` whose target is not a bucket. So a call that this file does not know counts as a change.
Beside the record, each case compares the stand-in account (its stacks, buckets, parameters and object versions) and every file under the home
folder (the receipt, the client's settings, the install folder) before and after the run.
"""

from __future__ import annotations

import hashlib
import json
import os
import unittest

import test_setup_b1012_runner_stack_left_deployed as b1012
import test_setup_b1012_update_kept_client as kept
import test_setup_b1018_runner_stack_no_bucket as b1018
from setup_full_support import normalize
from test_setup_full_state import StateBase

RUNNER = b1012.RUNNER
TAGS = b1018.TAGS
WHERE = ("--profile", "work", "--region", "us-east-1")
DRY_FULL = ("--full", *WHERE, "--dry-run")
DRY_LOCAL = ("--full", "--build-on", "local", *WHERE, "--dry-run")
DRY_LINE = "DRY RUN: nothing is written"
DRY_END = "Nothing was written. Run again without --dry-run to do it."
# what a dry run of a full setup on a deployed stage says of a runner that an earlier setup left, and of a rolled-back stack that carries setup's tag
WOULD_REMOVE = ("A run without --dry-run removes the runner from an earlier setup once the client is in place (--keep-runner keeps it); this dry "
                "run removes nothing.")
WOULD_DELETE = (" It carries setup's tag, so a run without --dry-run deletes it once the client is in place, as a setup that installs a runner "
                "deletes it before it makes the stack (--keep-runner keeps it); this dry run deletes nothing.")
READS = ("describe-", "list-", "get-", "head-", "batch-get-", "wait", "validate-")


def changes(call: list) -> bool:
    """True for a call of the stand-in's record that is not a read (see the head of this file)."""
    n = normalize(call)
    if len(n) < 2 or "--generate-cli-skeleton" in n:
        return False
    if n[:2] == ["s3", "cp"]:
        return len(n) < 4 or n[3].startswith("s3://")
    return not n[1].startswith(READS)


class ReadsOnly:
    """`quiet` makes one run and holds that it made no changing call and left the stand-in account and the home folder as they were."""

    def account(self) -> dict:
        w = self.world()
        return {k: w.get(k) for k in ("stacks", "buckets", "params", "versions")}

    def files(self) -> dict:
        out = {}
        for p in sorted(self.home.rglob("*")):
            if p.is_symlink():
                out[str(p)] = "link " + os.readlink(p)
            elif p.is_file():
                out[str(p)] = hashlib.sha256(p.read_bytes()).hexdigest()
            else:
                out[str(p)] = "folder"
        return out

    def quiet(self, *args: str, exits: tuple = (0,), says: str = DRY_LINE, **env: str):
        account, files, mark = self.account(), self.files(), len(self.calls())
        p = self.run_full(*args, **env)
        said = " ".join((p.stdout + p.stderr).split())
        self.assertIn(says, said, "TRIGGER PRESENT: the run is a preview\n" + self.out(p))
        self.assertIn(p.returncode, exits, self.out(p))
        made = [" ".join(str(x) for x in normalize(c))[:170] for c in self.calls()[mark:] if changes(c)]
        self.assertEqual(made, [], "the run made a changing call:\n" + self.out(p))
        self.assertEqual(self.account(), account, "the stacks, buckets, parameters and objects of the account are as they were")
        self.assertEqual(self.files(), files, "no file under the home folder was written, changed or removed")
        return p

    def put(self, kind: str) -> None:
        """The runner stack of the stand-in account: none, a runner that names its bucket, or a stack without an output in the state `kind`."""
        w = self.open_world()
        w.w["stacks"].pop(RUNNER, None)
        if kind == "runner":
            w.make_runner()
        elif kind == "REVIEW_IN_PROGRESS":
            w.w["stacks"][RUNNER] = {"outputs": {}, "status": kind}
        elif kind != "none":
            w.w["stacks"][RUNNER] = {"outputs": {}, "status": kind, "tags": dict(TAGS)}
        w.save()

    def write_word(self, word: str) -> bytes:
        path = self.receipt_path()
        doc = json.loads(path.read_text())
        doc["retained"] = word
        path.write_text(json.dumps(doc, indent=2) + "\n")
        return path.read_bytes()


class LeftRunnerCase(ReadsOnly, b1012.DeployedBase):
    """A runner that an earlier setup left on a deployed stage: a dry run of the full setup removes nothing of it."""

    def left(self, args: tuple, real: tuple):
        self.put("runner")
        self.seed_object("client/left-by-an-earlier-setup", b"left")
        self.mark = len(self.calls())
        p = self.quiet(*args)
        said = self.said(p)
        self.assertIn("already deployed", said, "TRIGGER PRESENT: the stage is deployed\n" + self.out(p))
        self.assertIn(DRY_END, said, "TRIGGER PRESENT: the dry run went to its end\n" + self.out(p))
        self.assertTrue(self.s3_exists("client/left-by-an-earlier-setup"), "the object in the runner's bucket stands")
        self.assertEqual(said.count(WOULD_REMOVE), 1, "one sentence says what a run without --dry-run does:\n" + self.out(p))
        for words in (b1012.REMOVED_LATER, "Removing the runner stack", "runner removed", "RETAINED"):
            self.assertNotIn(words, said)
        self.assertEqual(self.later("ssm", "put-parameter"), [], "the deploy lock is not taken")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "no delete-stack call")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "CREATE_COMPLETE", "the runner stack stands")
        self.assertIn(self.bucket, self.world()["buckets"], "the runner's bucket stands")
        # the same stage without --dry-run: the runner goes, so the dry run above stood before a real removal
        q = self.run_full(*real)
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertEqual(self.said(q).count(b1012.REMOVED_LATER), 1, self.out(q))
        self.assertNotIn(WOULD_REMOVE, self.said(q))
        self.assertIn("runner removed", self.said(q), "TRIGGER PRESENT: a run without --dry-run removes this runner\n" + self.out(q))
        self.assertNotIn(RUNNER, self.world()["stacks"])
        return p

    def test_b1018_a_dry_run_removes_no_runner_that_an_earlier_setup_left(self) -> None:
        self.left(DRY_FULL, self.ARGS)

    def test_b1018_a_dry_run_with_the_answers_given_removes_none_either(self) -> None:
        self.left(self.ARGS + ("--dry-run",), self.ARGS)

    def test_b1018_a_dry_run_on_the_local_route_removes_none_either(self) -> None:
        self.local_tools()
        self.left(DRY_LOCAL, self.LOCAL)


class RolledBackCase(ReadsOnly, b1012.DeployedBase):
    """A runner stack in ROLLBACK_COMPLETE that names no bucket and carries setup's tag: a dry run of the full setup does not delete it."""

    def rolled_back(self, args: tuple, real: tuple):
        self.put("ROLLBACK_COMPLETE")
        self.mark = len(self.calls())
        p = self.quiet(*args)
        said = self.said(p)
        self.assertIn("already deployed", said, "TRIGGER PRESENT: the stage is deployed\n" + self.out(p))
        self.assertIn(DRY_END, said, "TRIGGER PRESENT: the dry run went to its end\n" + self.out(p))
        self.assertEqual(self.later(*b1018.TAG_READ), [b1018.TAG_READ], "TRIGGER PRESENT: the tags were read, and they are setup's")
        self.assertEqual(said.count(b1018.ROLLED_BACK + WOULD_DELETE), 1, "one sentence says what a run without --dry-run does:\n" + self.out(p))
        for words in (b1018.DELETED_LATER, b1018.DELETING, f"the stack {RUNNER} is deleted", "RETAINED"):
            self.assertNotIn(words, said)
        self.assertEqual(self.later("ssm", "put-parameter"), [], "the deploy lock is not taken")
        self.assertEqual(self.later("cloudformation", "delete-stack"), [], "no delete-stack call")
        self.assertEqual(self.world()["stacks"][RUNNER]["status"], "ROLLBACK_COMPLETE", "the stack stands")
        # the same stage without --dry-run: the stack is deleted, so the dry run above stood before a real delete
        q = self.run_full(*real)
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertEqual(self.said(q).count(b1018.ROLLED_BACK + b1018.DELETED_LATER), 1, self.out(q))
        self.assertNotIn(WOULD_DELETE, self.said(q))
        self.assertNotIn(RUNNER, self.world()["stacks"], "TRIGGER PRESENT: a run without --dry-run deletes this stack\n" + self.out(q))
        return p

    def test_b1018_a_dry_run_deletes_no_rolled_back_stack_that_carries_setups_tag(self) -> None:
        self.rolled_back(DRY_FULL, self.ARGS)

    def test_b1018_a_dry_run_on_the_local_route_deletes_none_either(self) -> None:
        self.local_tools()
        self.rolled_back(DRY_LOCAL, self.LOCAL)


class ReceiptCase(ReadsOnly, b1012.DeployedBase):
    """The receipt's word `retained`: a dry run leaves the receipt byte for byte as it was."""

    def test_b1019_a_dry_run_leaves_the_receipt_as_it_was_whatever_stands(self) -> None:
        for kind in ("none", "ROLLBACK_COMPLETE", "runner"):
            with self.subTest(stack=kind):
                self.put(kind)
                before = self.write_word(f"stack {RUNNER}")
                self.quiet(*DRY_FULL)
                self.assertEqual(self.receipt_path().read_bytes(), before, "the receipt is byte for byte as it was")
                # the same stage without --dry-run ends with no runner retained and clears the word, so the dry run above stood before a real write
                q = self.run_full(*self.ARGS)
                self.assertEqual(q.returncode, 0, self.out(q))
                self.assertEqual(self.receipt().get("retained", ""), "", "TRIGGER PRESENT: a run without --dry-run clears this word\n" + self.out(q))


class DeployedRoutesCase(ReadsOnly, b1012.DeployedBase):
    """The other previews of a deployed stage, whatever stands under the runner's name: reads only."""

    KINDS = ("none", "runner", "ROLLBACK_COMPLETE", "CREATE_FAILED", "REVIEW_IN_PROGRESS")

    def test_b1018_a_dry_run_that_keeps_the_runner_only_reads(self) -> None:
        for kind in self.KINDS:
            with self.subTest(stack=kind):
                self.put(kind)
                self.quiet(*DRY_FULL, "--keep-runner")

    def test_b1018_a_dry_run_beside_a_stack_that_is_only_named_only_reads(self) -> None:
        self.local_tools()
        for kind in ("none", "CREATE_FAILED", "REVIEW_IN_PROGRESS"):
            for args in (DRY_FULL, DRY_LOCAL):
                with self.subTest(stack=kind, route=args[1]):
                    self.put(kind)
                    self.quiet(*args)

    def test_b1018_a_preflight_only_reads(self) -> None:
        for kind in self.KINDS:
            with self.subTest(stack=kind):
                self.put(kind)
                self.quiet("--full", *WHERE, "--preflight-only", says="Preflight finished")

    def test_b1018_a_dry_run_of_a_teardown_only_reads(self) -> None:
        for kind in self.KINDS:
            with self.subTest(stack=kind):
                self.put(kind)
                self.quiet("--teardown", *WHERE, "--dry-run")

    def test_b1018_a_dry_run_of_the_client_only_setup_calls_nothing(self) -> None:
        self.put("runner")
        mark = len(self.calls())
        self.quiet(*WHERE, "--dry-run")
        self.assertEqual(self.calls()[mark:], [], "the client-only dry run makes no AWS call")


class UpdateRoutesCase(ReadsOnly, b1012.DeployedBase):
    """A dry run and a preflight of an update that would build: reads only, with or without a runner stack."""

    def test_b1018_a_dry_run_and_a_preflight_of_an_update_only_read(self) -> None:
        self.commit_more()
        dry = ("--update", *WHERE, "--dry-run")
        for kind in ("none", "runner", "ROLLBACK_COMPLETE"):
            for args, says in ((dry, DRY_LINE), (dry + ("--keep-runner",), DRY_LINE), (dry + ("--allow-active-runs",), DRY_LINE),
                               (dry + ("--wait-for-runs", "5"), DRY_LINE), (("--update", *WHERE, "--preflight-only"), "Preflight finished")):
                with self.subTest(stack=kind, args=" ".join(args[3:])):
                    self.put(kind)
                    self.quiet(*args, says=says)


class FreshRoutesCase(ReadsOnly, StateBase):
    """A stage that is not deployed: the previews only read, also beside a runner that an earlier setup left."""

    def test_b1018_the_previews_of_a_stage_that_is_not_deployed_only_read(self) -> None:
        for tool in ("cargo", "cargo-zigbuild", "zig", "node", "docker", "python3"):
            self.write_stub(tool, "#!/bin/sh\nexit 0\n")
        for kind in ("none", "runner"):
            for args, says, exits in ((DRY_FULL, DRY_LINE, (0,)), (DRY_FULL + ("--keep-runner",), DRY_LINE, (0,)), (DRY_LOCAL, DRY_LINE, (0,)),
                                      (("--full", *WHERE, "--preflight-only"), "Preflight finished", (0,)),
                                      (("--update", *WHERE, "--dry-run"), DRY_LINE, (7,)), (("--teardown", *WHERE, "--dry-run"), DRY_LINE, (0,))):
                with self.subTest(stack=kind, args=" ".join(args)):
                    self.put(kind)
                    self.quiet(*args, says=says, exits=exits)


class KeptClientRoutesCase(ReadsOnly, kept.KeptClientBase):
    """The update that would install the client it kept: its dry run and its preflight only read and leave the receipt and the kept client."""

    def test_b1018_a_dry_run_and_a_preflight_of_that_update_only_read(self) -> None:
        for kind in ("none", "runner", "ROLLBACK_COMPLETE"):
            for args, says in ((kept.DRY, DRY_LINE), (kept.DRY + ("--keep-runner",), DRY_LINE), (kept.PREFLIGHT, "Preflight finished")):
                with self.subTest(stack=kind, args=" ".join(args[3:])):
                    self.put(kind)
                    p = self.quiet(*args, says=says)
                    self.assertIn(kept.USED_AGAIN, " ".join((p.stdout + p.stderr).split()), "TRIGGER PRESENT: this update would install the kept client")


if __name__ == "__main__":
    unittest.main()
