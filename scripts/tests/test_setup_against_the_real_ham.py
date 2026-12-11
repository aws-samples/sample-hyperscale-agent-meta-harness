"""The contract test of `setup.sh --client-only` against the real `ham` built from this checkout.

Every other test of setup.sh runs it with a stand-in `ham` (`STUB_HAM` of test_setup_script.py), so a change to the real client's
commands, its config file or its rules could break the setup a person runs while every setup test stays green. This file runs the real
script with the real client: the client-only path installs the `ham` that cargo built from this checkout (`--from DIR`, the folder shape of
scripts/build-macos-driver.sh: the binary and its SHA256SUMS) under a temporary HOME, and the cases check what a user relies on afterwards:

  install     setup ends with exit 0, installs the built file unchanged and `ham --version` prints the version of the root VERSION file;
  config      `ham config get` reads what setup wrote with the real client's `config set`, and `config get` and `config set` work on that file;
  rules       `ham rules init`, run by setup, wrote the default rules of crates/ham-core/assets/default-rules.md, and a second run keeps them;
  models      `ham models` lists the built-in models offline; `ham models --server` refuses with one sentence when no stage is set and names
              the call and the address when the stage URL does not answer (a closed port on 127.0.0.1; no stage exists in the test);
  writes      the setup run writes nothing outside the temporary HOME and the session TMPDIR: the checkout, the real HOME's settings, client and
              AWS folders and the top of /tmp are listed before and after the run.

No case reaches AWS. The AWS profile is an IAM Identity Center profile, so setup asks the AWS CLI for its version; the stand-in AWS CLI on the
PATH answers `--version` and refuses every other call, and each case fails when its log holds another call. The case of a stage that does not
answer switches the client to a profile of a key pair made at run time in the temporary HOME and to a stage URL on a closed local port. `ham doctor` does not run (no endpoint is
configured by setup): with an endpoint it would ask the Bedrock control plane of the account for its data retention mode.

The client is built once per class: `scripts/cargo-slot.sh cargo build --release --locked -p ham --bin ham` in this checkout, into the caller's
CARGO_TARGET_DIR (cargo's own `target/` when unset), because a new target folder would be a cold build of several minutes on every run; the
binary is then copied into the temporary folder of each case. HAMH_TEST_HAM_BIN names a built client to use instead. Without cargo and without
that variable the cases skip with the reason named.

Run on a Linux machine with the tools pinned in `tools.lock`:
  $HAMH_PYTHON -m unittest discover -s scripts/tests -p test_setup_against_the_real_ham.py
"""

from __future__ import annotations

import os
import secrets
import shutil
import socket
import subprocess  # nosec B404: tests start bash, cargo and the built client with argument lists, never a shell
import unittest
from pathlib import Path

from setup_waits import limit
from test_setup_script import REPO, STUB_AWS, SetupBase, sha256_of, tree_state

VERSION = (REPO / "VERSION").read_text(encoding="utf-8").strip()
DEFAULT_RULES = REPO / "crates" / "ham-core" / "assets" / "default-rules.md"
# An IAM Identity Center profile: setup.sh asks the AWS CLI for its version (`check_aws_cli`) and reads no credential.
SSO_PROFILE = "[profile sso1]\nregion = us-east-1\nsso_session = corp\nsso_role_name = Developer\n\n[sso-session corp]\nsso_region = us-east-1\n"
# The folders of the checkout that a build or a test run changes on its own: they are not part of what setup may not write.
CHECKOUT_SKIP = {".git", "target", "node_modules", "__pycache__", ".pytest_cache"}
# The client's settings folders, its install folder and the AWS folder of the real HOME: where a setup that ignored HOME would write.
REAL_HOME_PLACES = (".config/ham", ".config/cah", ".local/bin", ".aws")  # COMPAT-CAH: the earlier settings folder
# The limit of the one build of the client, in seconds on a free host: a cold release build took about 5 minutes on 2 CPUs.
BUILD_LIMIT = 3600.0
# The system temp folder: the case lists its top entries before and after the setup run, and creates nothing there.
SYSTEM_TMP = Path("/tmp")  # nosec B108: system temp path as test data that is refused, missing or compared as text, nothing is created there


def checkout_state(root: Path) -> dict:
    """Every file of the checkout outside CHECKOUT_SKIP with its size and modification time (no hash: the checkout holds thousands of files)."""
    state = {}
    for top, dirs, files in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in CHECKOUT_SKIP)
        for name in sorted(files):
            p = Path(top) / name
            try:
                st = p.lstat()
            except FileNotFoundError:
                continue
            state[str(p.relative_to(root))] = (st.st_size, st.st_mtime_ns)
    return state


def closed_port() -> int:
    """A port on 127.0.0.1 that nothing listens on: bound once to get a free number, then closed."""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def build_ham() -> tuple:
    """(the built client, "") or (None, the reason the cases skip)."""
    named = os.environ.get("HAMH_TEST_HAM_BIN", "")
    if named:
        p = Path(named)
        if p.is_file() and os.access(p, os.X_OK):
            return p, ""
        return None, f"HAMH_TEST_HAM_BIN names {named}, which is not an executable file"
    cargo = shutil.which("cargo")
    if not cargo:
        return None, "NOT RUN: cargo is not installed and HAMH_TEST_HAM_BIN is not set, so there is no real ham to run setup.sh against"
    tmpdir = os.environ.get("TMPDIR")
    if not tmpdir:
        return None, "NOT RUN: TMPDIR is not set, and the build log of the client is kept only in the session's TMPDIR"
    log = Path(tmpdir) / "setup-against-the-real-ham-build.log"
    with open(log, "w", encoding="utf-8") as out:
        p = subprocess.run(["bash", str(REPO / "scripts" / "cargo-slot.sh"), cargo, "build", "--release", "--locked", "-p", "ham", "--bin", "ham"],  # nosec B603: argument list, no shell; B607: bash on PATH
                           cwd=str(REPO), stdout=out, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, timeout=limit(BUILD_LIMIT), check=False)
    if p.returncode != 0:
        raise AssertionError(f"cargo build -p ham failed (exit {p.returncode}); its output is in {log}")
    target = Path(os.environ["CARGO_TARGET_DIR"]) if os.environ.get("CARGO_TARGET_DIR") else REPO / "target"
    return target / "release" / "ham", ""


class RealHamBase(SetupBase):
    """A temporary HOME, the stand-in AWS CLI, and a folder that holds the real client and its SHA256SUMS, as `--from` takes it."""

    built = None
    skip_reason = ""

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        cls.built, cls.skip_reason = build_ham()

    def setUp(self) -> None:
        if self.built is None:
            self.skipTest(self.skip_reason)
        super().setUp()
        (self.home / ".aws" / "config").write_text(SSO_PROFILE)
        self.write_stub("aws", STUB_AWS)
        self.artifact = self.tmp / "artifact"
        self.artifact.mkdir()
        shutil.copy2(self.built, self.artifact / "ham")
        (self.artifact / "ham").chmod(0o755)
        (self.artifact / "SHA256SUMS").write_text(f"{sha256_of(self.artifact / 'ham')}  ham\n")

    def assert_only_the_credential_check(self) -> None:
        calls = self.log_lines("aws.log")
        self.assertEqual([c for c in calls if c != "--version"], [], "the stand-in AWS CLI got a call other than the credential check")

    def setup_client_only(self, *extra: str, **env: str) -> subprocess.CompletedProcess:
        p = self.run_setup("--client-only", "--from", str(self.artifact), "--profile", "sso1", "--region", "us-east-1", "--yes", *extra, **env)
        self.assert_only_the_credential_check()
        return p

    def setup_ok(self, *extra: str) -> subprocess.CompletedProcess:
        p = self.setup_client_only(*extra)
        self.assertEqual(p.returncode, 0, self.out(p))
        return p

    def installed(self) -> Path:
        return self.prefix / "bin" / "ham"

    def ham(self, *args: str, **env: str) -> subprocess.CompletedProcess:
        """The installed client, in the environment setup.sh ran in."""
        p = subprocess.run([str(self.installed()), *args], capture_output=True, text=True, env=self.env(**env), cwd=str(self.tmp),  # nosec B603: argument list, no shell, the client under test  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
                           stdin=subprocess.DEVNULL, timeout=limit(120))
        self.assert_only_the_credential_check()
        return p



class InstallCase(RealHamBase):
    def test_setup_installs_the_built_ham_and_it_reports_the_version_of_the_version_file(self) -> None:
        p = self.setup_ok()
        self.assertEqual(sha256_of(self.installed()), sha256_of(self.artifact / "ham"), "setup installs the checked file unchanged")
        v = self.ham("--version")
        self.assertEqual((v.returncode, v.stdout.strip()), (0, f"ham v{VERSION}"), v.stderr)
        self.assertIn(f"installed: ham v{VERSION}", p.stdout)
        self.assertIn("ham runs and lists its models", p.stdout)
        # no endpoint is configured, so the smoke check is skipped and says why: the run is done (exit 0), not exit 3
        self.assertIn("Skipped: no apiEndpoint is set yet.", p.stdout)
        self.assertIn("--version", self.log_lines("aws.log"), "the SSO profile made setup ask the AWS CLI for its version")


class ConfigCase(RealHamBase):
    def test_config_get_reads_what_setup_wrote_and_config_set_changes_that_file(self) -> None:
        self.setup_ok()
        cfg = self.config_file()
        self.assertTrue(cfg.is_file(), "setup writes the profile and the Region through ham config set")
        for key, want in (("aws_profile", "sso1"), ("region", "us-east-1")):
            g = self.ham("config", "get", key)
            self.assertEqual((g.returncode, g.stdout.strip()), (0, want), g.stderr)
        s = self.ham("config", "set", "default_repo", "cc:hamh-e2e-demo")
        self.assertEqual(s.returncode, 0, s.stderr)
        g = self.ham("config", "get", "default_repo")
        self.assertEqual((g.returncode, g.stdout.strip()), (0, "cc:hamh-e2e-demo"), g.stderr)
        self.assertEqual(self.ham("config", "get", "aws_profile").stdout.strip(), "sso1", "config set changes only its own key")
        unset = self.ham("config", "get", "api_endpoint")
        self.assertNotEqual(unset.returncode, 0)
        self.assertIn("api_endpoint is not set", unset.stderr)

    def test_a_second_setup_run_finds_the_settings_in_place_and_keeps_the_other_keys(self) -> None:
        self.setup_ok()
        self.assertEqual(self.ham("config", "set", "default_repo", "cc:hamh-e2e-demo").returncode, 0)
        p = self.setup_ok()
        self.assertIn("aws_profile is already sso1", p.stdout)
        self.assertIn("region is already us-east-1", p.stdout)
        self.assertIn("same checksum", p.stdout)
        self.assertEqual(self.ham("config", "get", "default_repo").stdout.strip(), "cc:hamh-e2e-demo")


class RulesCase(RealHamBase):
    def test_setup_ran_rules_init_and_the_default_rules_are_the_shipped_text(self) -> None:
        p = self.setup_ok()
        rules = self.home / ".config" / "ham" / "rules" / "00-my-rules.md"
        self.assertTrue(rules.is_file(), self.out(p))
        self.assertEqual(rules.read_bytes(), DEFAULT_RULES.read_bytes())
        self.assertIn("rules are in place", p.stdout)
        before = sha256_of(rules)
        again = self.ham("rules", "init")
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertIn("already there; not changed", again.stdout)
        self.assertEqual(sha256_of(rules), before)


class ModelsCase(RealHamBase):
    def test_models_lists_the_built_in_models_offline(self) -> None:
        self.setup_ok()
        m = self.ham("models")
        self.assertEqual(m.returncode, 0, m.stderr)
        self.assertIn("global.anthropic.claude-sonnet-5-5", m.stdout)

    def test_models_of_the_stage_is_refused_with_one_sentence_when_no_stage_is_set(self) -> None:
        self.setup_ok()
        m = self.ham("models", "--server")
        self.assertNotEqual(m.returncode, 0)
        self.assertEqual(m.stdout, "")
        lines = [line for line in m.stderr.splitlines() if line.strip()]
        self.assertEqual(len(lines), 1, m.stderr)
        self.assertIn("No stage URL is set.", lines[0])
        self.assertIn("ham config set api_endpoint <url>", lines[0])
        self.assertIn(str(self.config_file()), lines[0])

    def test_models_of_the_stage_names_the_call_and_the_address_when_the_stage_does_not_answer(self) -> None:
        self.setup_ok()
        url = f"http://127.0.0.1:{closed_port()}/direct"
        self.assertEqual(self.ham("config", "set", "api_endpoint", url).returncode, 0)
        # a profile with a key pair made at run time, in the temporary HOME: the client signs without asking the AWS CLI (the SSO profile of the
        # setup run would make it ask for `configure export-credentials`), and the call goes to a closed local port only
        key_id, secret = "AKIA" + secrets.token_hex(8).upper(), secrets.token_urlsafe(30)
        (self.home / ".aws" / "credentials").write_text(f"[local]\naws_access_key_id = {key_id}\naws_secret_access_key = {secret}\n")
        self.assertEqual(self.ham("config", "set", "aws_profile", "local").returncode, 0)
        m = self.ham("models", "--server")
        self.assertNotEqual(m.returncode, 0)
        self.assertIn("GET /v1/direct/models", m.stderr)
        self.assertIn("127.0.0.1", m.stderr)
        self.assertNotIn(secret, m.stdout + m.stderr)



class WritesCase(RealHamBase):
    def test_the_setup_run_writes_nothing_outside_the_temporary_home_and_tmpdir(self) -> None:
        real_home = Path(os.environ.get("HOME") or "/nonexistent")
        places = {rel: tree_state(real_home / rel) for rel in REAL_HOME_PLACES}
        checkout = checkout_state(REPO)
        tmp_top = sorted(os.listdir(SYSTEM_TMP)) if SYSTEM_TMP.is_dir() else []
        home_before = set(tree_state(self.home))
        tmp_before = set(tree_state(self.tmp))

        self.setup_ok()

        for rel, state in places.items():
            self.assertEqual(tree_state(real_home / rel), state, f"setup changed {real_home / rel} of the real HOME")
        after = checkout_state(REPO)
        self.assertEqual(sorted(k for k in set(after) | set(checkout) if after.get(k) != checkout.get(k)), [], "setup changed files of the checkout")
        if SYSTEM_TMP not in self.tmp.parents:
            self.assertEqual(sorted(os.listdir(SYSTEM_TMP)) if SYSTEM_TMP.is_dir() else [], tmp_top, "setup left a file at the top of /tmp")
        new_in_home = sorted(set(tree_state(self.home)) - home_before)
        self.assertIn(".local/bin/ham", new_in_home)
        self.assertIn(".config/ham/config.toml", new_in_home)
        allowed = (".config", ".config/ham", ".local", ".local/bin")
        outside = [p for p in new_in_home if p not in allowed and not p.startswith((".config/ham/", ".local/bin/"))]
        self.assertEqual(outside, [], "the temporary HOME holds files outside the client's settings folder and its install folder")
        # what setup itself left in TMPDIR, besides the temporary HOME and the log of the stand-in AWS CLI
        new_in_tmp = sorted(p for p in set(tree_state(self.tmp)) - tmp_before if p != "home" and not p.startswith(("home/", "logs/")))
        self.assertEqual(new_in_tmp, [], "setup left files in TMPDIR")


if __name__ == "__main__":
    unittest.main()

