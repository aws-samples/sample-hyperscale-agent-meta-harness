#!/usr/bin/env python3
"""Two promises of a preview of setup.

A DRY RUN STARTS NO CLIENT COMMAND. `setup.sh --help` and README.md say that a dry run creates and writes nothing and runs no client command.
The config step of setup.sh (cfg_set) asked the client for the value of each setting it would write (`config get`) before it looked at the
dry-run switch, so a dry run on a machine with a client started the client once for each setting. In a dry run setup now reads the value from
the client's settings file itself, as it already does for its own choice of profile, endpoint and Region (read_cfg_key), and the lines of the
plan are the same: `<key> is already <value>` or `would run: ... config set <key> <value>`. Every test here reads the stand-in client's record
of calls after the run: a dry run adds no line to it.

A PREFLIGHT SAYS WHAT A RUN WOULD DO. `--preflight-only` beside a runner stack whose first create rolled back and that carries setup's two
tags said that the stack "is deleted once the client is in place" in a run that deletes nothing. It now says the form of the dry run: a run
without --preflight-only deletes it, and this preflight deletes nothing.

No real account is called: the stand-in account and the stand-in client of the setup tests.
"""

from __future__ import annotations

import unittest

import test_setup_b1012_runner_stack_left_deployed as b1012
import test_setup_b1012_update_kept_client as kept
import test_setup_b1018_dry_run as dry
import test_setup_b1018_runner_stack_no_bucket as b1018
from test_setup_full_state import StateBase

RUNNER = b1012.RUNNER
WHERE = dry.WHERE
DRY_LINE = dry.DRY_LINE
CLIENT_ONLY = (*WHERE, "--dry-run")
TEARDOWN = ("--teardown", *WHERE, "--dry-run")
UPDATE = ("--update", *WHERE, "--dry-run")
PREFLIGHT_FULL = ("--full", *WHERE, "--preflight-only")
WOULD_DELETE_PREFLIGHT = (" It carries setup's tag, so a run without --preflight-only deletes it once the client is in place, as a setup that installs "
                          "a runner deletes it before it makes the stack (--keep-runner keeps it); this preflight deletes nothing.")


class NoClientStart(dry.ReadsOnly):
    """`silent` makes one dry run and holds that the stand-in client was not started by it."""

    def silent(self, *args: str, exits: tuple = (0,), **env: str):
        before = len(self.log_lines())
        p = self.run_full(*args, **env)
        said = " ".join((p.stdout + p.stderr).split())
        self.assertIn(DRY_LINE, said, "TRIGGER PRESENT: the run is a dry run\n" + self.out(p))
        self.assertIn(p.returncode, exits, self.out(p))
        self.assertEqual(self.log_lines()[before:], [], "a dry run starts no client command:\n" + self.out(p))
        return said


class DeployedDryRunCase(NoClientStart, b1012.DeployedBase):
    """A deployed stage and a client that an earlier setup installed: no dry run starts that client, whatever stands under the runner's name."""

    KINDS = ("none", "runner", "ROLLBACK_COMPLETE")

    def test_b1025_a_dry_run_of_a_full_setup_reads_the_settings_itself_and_says_the_same_lines(self) -> None:
        before = len(self.log_lines())
        self.assertGreater(before, 0, "TRIGGER PRESENT: a client stands on this machine and the setup that deployed the stage ran it")
        said = self.silent(*dry.DRY_FULL)
        self.assertIn("ok aws_profile is already work", said, "the plan still says what the settings file holds:\n" + said[-1500:])
        self.assertIn("ok region is already us-east-1", said)
        self.assertIn("ok api_endpoint is already https://", said)
        self.assertNotIn("config set", said, "nothing would be set: the three settings hold the stage's values")

    def test_b1025_a_dry_run_names_the_setting_it_would_write(self) -> None:
        cfg = self.config_file()
        text = cfg.read_text()
        self.assertIn('region = "us-east-1"', text, "TRIGGER PRESENT: the settings file holds the Region\n" + text)
        cfg.write_text(text.replace('region = "us-east-1"', 'region = "eu-west-1"'))
        said = self.silent(*dry.DRY_FULL)
        self.assertIn("would run: ham config set region us-east-1", said, said[-1500:])
        self.assertIn("ok aws_profile is already work", said)
        # the fourth setting, which only --default-repo writes: the file holds it, so the dry run of the client-only setup leaves it
        cfg.write_text(cfg.read_text() + 'defaultRepo = "cc:hamh-e2e-demo"\n')
        said = self.silent(*CLIENT_ONLY, "--default-repo", "cc:hamh-e2e-demo")
        self.assertIn("ok default_repo is already cc:hamh-e2e-demo", said, said[-1500:])
        self.assertNotIn("config set default_repo", said)

    def test_b1025_a_run_without_dry_run_asks_the_client_as_before(self) -> None:
        # regression: passes before the change. Only the dry run reads the settings file itself
        before = len(self.log_lines())
        p = self.run_full(*self.ARGS)
        self.assertEqual(p.returncode, 0, self.out(p))
        asked = [line for line in self.log_lines()[before:] if line.startswith("config get ")]
        # setup asks for each of the three when it starts (cfg_get) and once more in its config step (cfg_set); the endpoint again before the
        # smoke check. A config step that read the settings file itself would ask one time less for each
        counts = {key: asked.count(f"config get {key}") for key in ("api_endpoint", "aws_profile", "region")}
        self.assertEqual(counts, {"api_endpoint": 3, "aws_profile": 2, "region": 2},
                         "the config step of a run asks the client for the value each setting holds:\n" + "\n".join(asked))
        said = " ".join((p.stdout + p.stderr).split())
        self.assertIn("ok aws_profile is already work", said)
        self.assertIn("ok region is already us-east-1", said)

    def test_b1025_no_dry_run_of_a_full_setup_starts_the_client(self) -> None:
        self.local_tools()
        for kind in self.KINDS:
            for args in (dry.DRY_FULL, dry.DRY_FULL + ("--keep-runner",), dry.DRY_FULL + ("--yes", "--acknowledge-costs"), dry.DRY_LOCAL):
                with self.subTest(stack=kind, args=" ".join(args)):
                    self.put(kind)
                    self.silent(*args)

    def test_b1025_no_other_dry_run_on_a_deployed_stage_starts_the_client(self) -> None:
        for kind in self.KINDS:
            for args in (CLIENT_ONLY, CLIENT_ONLY + ("--default-repo", "cc:hamh-e2e-demo"), TEARDOWN, UPDATE, UPDATE + ("--keep-runner",)):
                with self.subTest(stack=kind, args=" ".join(args)):
                    self.put(kind)
                    said = self.silent(*args)
                    if "--default-repo" in args:
                        self.assertIn("would run: ham config set default_repo cc:hamh-e2e-demo", said, "the fourth setting is read from the file too")

    def test_b1025_no_dry_run_of_an_update_that_would_build_starts_the_client(self) -> None:
        self.commit_more()
        for kind in self.KINDS:
            for args in (UPDATE, UPDATE + ("--keep-runner",), UPDATE + ("--allow-active-runs",), UPDATE + ("--wait-for-runs", "5")):
                with self.subTest(stack=kind, args=" ".join(args)):
                    self.put(kind)
                    self.silent(*args)


class FreshDryRunCase(NoClientStart, StateBase):
    """A stage that is not deployed and a client on the search path: no dry run starts it."""

    def test_b1025_no_dry_run_on_a_stage_that_is_not_deployed_starts_the_client(self) -> None:
        self.ham_on_path()
        for tool in ("cargo", "cargo-zigbuild", "zig", "node", "docker", "python3"):
            self.write_stub(tool, "#!/bin/sh\nexit 0\n")
        for kind in ("none", "runner"):
            for args, exits in ((dry.DRY_FULL, (0,)), (dry.DRY_FULL + ("--keep-runner",), (0,)), (dry.DRY_LOCAL, (0,)), (UPDATE, (7,)), (TEARDOWN, (0,)),
                                (CLIENT_ONLY, (0,))):
                with self.subTest(stack=kind, args=" ".join(args)):
                    self.put(kind)
                    self.silent(*args, exits=exits)


class KeptClientDryRunCase(NoClientStart, kept.KeptClientBase):
    """The update that would install the client it kept: its dry run starts no client."""

    def test_b1025_no_dry_run_of_that_update_starts_the_client(self) -> None:
        for kind in ("none", "runner", "ROLLBACK_COMPLETE"):
            for args in (kept.DRY, kept.DRY + ("--keep-runner",)):
                with self.subTest(stack=kind, args=" ".join(args[3:])):
                    self.put(kind)
                    said = self.silent(*args)
                    self.assertIn(kept.USED_AGAIN, said, "TRIGGER PRESENT: this update would install the kept client")


class PreflightSentenceCase(dry.ReadsOnly, b1012.DeployedBase):
    """--preflight-only beside a rolled-back stack that carries setup's two tags says what a run without it does, and deletes nothing."""

    def test_b1025_a_preflight_of_a_full_setup_says_that_it_deletes_nothing(self) -> None:
        self.put("ROLLBACK_COMPLETE")
        p = self.quiet(*PREFLIGHT_FULL, says="Preflight finished")
        said = self.said(p)
        self.assertEqual(said.count(b1018.ROLLED_BACK + WOULD_DELETE_PREFLIGHT), 1, "one sentence says what a run without --preflight-only does:\n" + self.out(p))
        self.assertNotIn(b1018.DELETED_LATER, said, "a run that deletes nothing does not say that the stack is deleted")
        self.assertIn(RUNNER, self.world()["stacks"], "the stack stands")
        q = self.run_full(*self.ARGS)
        self.assertEqual(q.returncode, 0, self.out(q))
        self.assertIn(b1018.ROLLED_BACK + b1018.DELETED_LATER, self.said(q), "TRIGGER PRESENT: the run without --preflight-only says that it deletes the stack")
        self.assertNotIn(RUNNER, self.world()["stacks"], "TRIGGER PRESENT: and it deletes the stack")

    def test_b1025_a_preflight_and_a_dry_run_together_say_the_dry_runs_sentence(self) -> None:
        self.put("ROLLBACK_COMPLETE")
        p = self.quiet("--full", *WHERE, "--preflight-only", "--dry-run", says="Preflight finished")
        self.assertEqual(self.said(p).count(b1018.ROLLED_BACK + dry.WOULD_DELETE), 1, self.out(p))


class KeptClientPreflightCase(dry.ReadsOnly, kept.KeptClientBase):
    """The update that would install the client it kept reads such a stack itself before its plan: its preflight says the same form."""

    def test_b1025_a_preflight_of_that_update_says_that_it_deletes_nothing(self) -> None:
        self.put("ROLLBACK_COMPLETE")
        p = self.quiet(*kept.PREFLIGHT, says="Preflight finished")
        said = " ".join((p.stdout + p.stderr).split())
        self.assertIn(kept.USED_AGAIN, said, "TRIGGER PRESENT: this update would install the kept client")
        self.assertEqual(said.count(b1018.ROLLED_BACK + WOULD_DELETE_PREFLIGHT), 1, self.out(p))
        self.assertNotIn(b1018.DELETED_LATER, said)


if __name__ == "__main__":
    unittest.main()
