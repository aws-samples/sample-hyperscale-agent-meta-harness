"""Issue 896: the top-level tests/ folder of a closure crate is no input of the worker image key.

The worker image is tagged `in-<key>`; a moved key builds and deploys a new image. The release build of
agentd (`cargo zigbuild --release --locked -p agentd`, scripts/lib/agentd_build.py) reads no file under a
crate's tests/, so a commit that changes only tests there must leave `digests.image_key`,
`digests.worker_image_key`, deploy.py's worker tag and the pin of scripts/image-key-guard.sh alone. Every
other part of a closure crate (src/, a `src/tests/` module folder, Cargo.toml, build.rs, examples/,
AGENTS.md) stays an input. Each case builds a small git repository and a fake `cargo metadata`
(CI_CARGO_BIN), so nothing here builds Rust or reaches another host.
"""

from __future__ import annotations

import json
import os
import subprocess  # nosec B404: tests start the scripts under test and git with argument lists, never a shell
import sys
import tempfile
import types
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
GUARD = REPO / "scripts" / "image-key-guard.sh"
sys.path.insert(0, str(REPO / "scripts" / "lib"))
import digests  # noqa: E402
import deploy  # noqa: E402

PIN = "engine/policy/image-key.pin"
CLOSURE = ["crates/agentd", "crates/harness-protocol"]
# Files under the top-level tests/ folder of each closure crate, changed or added.
TEST_FILES = ("crates/agentd/tests/all.rs", "crates/agentd/tests/i896_new_case.rs",
              "crates/agentd/tests/fixtures/run.json", "crates/harness-protocol/tests/schemas.rs",
              "crates/harness-protocol/tests/fixtures/new/row.json")
# The parts of a closure crate the release build reads or that the key keeps on purpose.
CRATE_INPUTS = ("crates/agentd/src/main.rs", "crates/agentd/Cargo.toml", "crates/agentd/build.rs",
                "crates/harness-protocol/src/lib.rs", "crates/harness-protocol/Cargo.toml",
                "crates/harness-protocol/build.rs", "crates/agentd/examples/engine_launch.rs",
                "crates/agentd/AGENTS.md")


def git(cwd: Path, *args: str) -> str:
    env = dict(os.environ, GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@example.com",
               GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@example.com")
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True, env=env).stdout.strip()  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool; B607: bare name of a standard tool such as git, bash, grep or uv looked up on PATH, as the scripts under test do


def metadata(root: Path) -> dict:
    """cargo metadata for three crates: agentd needs harness-protocol; worker-api is not a worker-image input."""
    def pkg(name: str) -> dict:
        return {"id": name, "name": name, "source": None, "manifest_path": f"{root}/crates/{name}/Cargo.toml"}

    def node(name: str, *deps: str) -> dict:
        return {"id": name, "deps": [{"pkg": d, "dep_kinds": [{"kind": None}]} for d in deps]}

    return {"workspace_root": str(root),
            "packages": [pkg(n) for n in ("agentd", "harness-protocol", "worker-api")],
            "resolve": {"nodes": [node("agentd", "harness-protocol"),
                                  node("harness-protocol"), node("worker-api", "harness-protocol")]}}


def make_repo() -> Path:
    root = (Path(tempfile.mkdtemp(prefix="i896-image-key-")) / "repo").resolve()
    files = {
        "Cargo.toml": "[workspace]\n", "Cargo.lock": "# lock\n", "AGENTS.md": "# docs\n", "accounts.json": "{}\n",
        "crates/agentd/Cargo.toml": '[package]\nname = "agentd"\n', "crates/agentd/AGENTS.md": "# agentd\n",
        "crates/agentd/build.rs": "fn main() {}\n", "crates/agentd/src/main.rs": "fn main() {}\n",
        "crates/agentd/src/tests/mod.rs": "// a module of the binary\n",
        "crates/agentd/examples/engine_launch.rs": "fn main() {}\n",
        "crates/agentd/tests/all.rs": "mod direct;\n", "crates/agentd/tests/fixtures/run.json": "{}\n",
        "crates/harness-protocol/Cargo.toml": '[package]\nname = "harness-protocol"\n',
        "crates/harness-protocol/build.rs": "fn main() {}\n", "crates/harness-protocol/src/lib.rs": "\n",
        "crates/harness-protocol/tests/schemas.rs": "#[test]\nfn t() {}\n",
        "crates/worker-api/Cargo.toml": '[package]\nname = "worker-api"\n', "crates/worker-api/src/main.rs": "fn main() {}\n",
        "images/tools/install.sh": "# tools\n", "images/worker-python/Dockerfile": "FROM x\n",
        "images/codebuild/worker-python.yml": "version: 0.2\n", "engine/lock.toml": 'schema = "1"\n',
        "engine/profiles/cline.toml": 'name = "cline"\n', "engine/catalog/live.json": "{}\n",
        "engine/policy/v1.json": "{}\n", "infra/lib/app.ts": "// app\n",
    }
    for rel, body in files.items():
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(body)
    git(root, "init", "-q", "-b", "main")
    git(root, "add", ".")
    git(root, "commit", "-q", "-m", "base")
    return root


def commit_change(root: Path, rel: str, body: str = "changed\n") -> None:
    (root / rel).parent.mkdir(parents=True, exist_ok=True)
    (root / rel).write_text(body)
    git(root, "add", rel)
    git(root, "commit", "-q", "-m", f"change {rel}")


class KeyCase(unittest.TestCase):
    def setUp(self) -> None:
        self.root = make_repo()

    def keys(self) -> tuple:
        """(image_key, worker_image_key, deploy's worker tag) of HEAD."""
        meta = metadata(self.root)
        tag = deploy.Deployer.image_tag(types.SimpleNamespace(root=self.root), deploy.WORKER_IMAGE, meta)
        return digests.image_key(self.root, CLOSURE), digests.worker_image_key(self.root, meta), tag

    def assert_same(self, before: tuple, rel: str) -> None:
        for name, old, new in zip(("image_key", "worker_image_key", "deploy image_tag"), before, self.keys()):
            self.assertEqual(new, old, f"{rel} moved {name}")

    def assert_moved(self, before: tuple, rel: str) -> None:
        for name, old, new in zip(("image_key", "worker_image_key", "deploy image_tag"), before, self.keys()):
            self.assertNotEqual(new, old, f"{rel} left {name} alone")

    def test_i896_a_tests_change_of_a_closure_crate_keeps_the_key_and_the_worker_tag(self) -> None:
        base = self.keys()
        self.assertEqual(base[2], f"in-{base[1]}")
        for rel in TEST_FILES:
            commit_change(self.root, rel)
            self.assert_same(base, rel)
        git(self.root, "rm", "-q", "crates/harness-protocol/tests/schemas.rs")
        git(self.root, "commit", "-q", "-m", "remove a test file")
        self.assert_same(base, "removing crates/harness-protocol/tests/schemas.rs")

    def test_i896_after_a_tests_only_commit_src_cargo_toml_build_rs_and_examples_still_move_the_key(self) -> None:
        for n, rel in enumerate(CRATE_INPUTS):
            crate = "/".join(rel.split("/")[:2])
            before = self.keys()
            commit_change(self.root, f"{crate}/tests/i896_{n}.rs")
            self.assert_same(before, f"{crate}/tests beside {rel}")
            commit_change(self.root, rel, f"// {rel} changed\n")
            self.assert_moved(before, rel)
            now = self.keys()
            self.assertEqual(now[2], f"in-{now[1]}", rel)

    def test_i896_a_closure_crate_that_is_not_in_the_tree_still_moves_the_key(self) -> None:
        # Splitting a crate into its children for the tests/ exclusion must not drop a crate the tree lacks: its absence is an input.
        with_missing = digests.image_key(self.root, [*CLOSURE, "crates/gone"])
        self.assertNotEqual(with_missing, digests.image_key(self.root, CLOSURE))
        commit_change(self.root, "crates/gone/src/lib.rs")
        self.assertNotEqual(digests.image_key(self.root, [*CLOSURE, "crates/gone"]), with_missing)

    def test_i896_only_the_top_level_tests_folder_leaves_the_key(self) -> None:
        before = self.keys()
        commit_change(self.root, "crates/agentd/tests/all.rs", "mod direct;\nmod more;\n")
        self.assert_same(before, "crates/agentd/tests/all.rs")
        for rel in ("crates/agentd/src/tests/mod.rs", "crates/agentd/tests-data/x.json",
                    "crates/harness-protocol/src/tests/case.rs"):
            before = self.keys()
            commit_change(self.root, rel)
            self.assert_moved(before, rel)


class GuardCase(unittest.TestCase):
    def setUp(self) -> None:
        self.root = make_repo()
        self.bin = self.root.parent / "bin"
        self.bin.mkdir()
        self.fake = self.bin / "cargo"
        meta = self.root.parent / "metadata.json"
        meta.write_text(json.dumps(metadata(self.root)))
        self.fake.write_text(f'#!/usr/bin/env bash\nif [ "$1" = metadata ]; then cat "{meta}"; else exit 9; fi\n')
        self.fake.chmod(0o755)

    def guard(self, *args: str) -> subprocess.CompletedProcess:
        env = dict(os.environ, CI_CARGO_BIN=str(self.fake))
        return subprocess.run(["bash", str(GUARD), "--root", str(self.root), *args],  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool; B607: bare name of a standard tool such as git, bash, grep or uv looked up on PATH, as the scripts under test do
                              capture_output=True, text=True, env=env, timeout=120)

    def test_i896_the_guard_passes_after_a_tests_only_commit_with_the_pin_unchanged(self) -> None:
        proc = self.guard("--update")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        git(self.root, "add", PIN)
        git(self.root, "commit", "-q", "-m", "pin")
        pin_commit = git(self.root, "rev-parse", "HEAD")
        pinned = (self.root / PIN).read_text()
        self.assertEqual(self.guard().returncode, 0)
        for rel in TEST_FILES:
            commit_change(self.root, rel)
            proc = self.guard()
            self.assertEqual(proc.returncode, 0, f"{rel}: {proc.stdout}{proc.stderr}")
            self.assertTrue(proc.stdout.startswith("IMAGE-KEY PASS "), proc.stdout)
        self.assertEqual((self.root / PIN).read_text(), pinned)
        self.assertEqual(git(self.root, "log", "-1", "--format=%H", "--", PIN), pin_commit)
        commit_change(self.root, "crates/agentd/src/main.rs", "fn main() { /* new */ }\n")
        proc = self.guard()
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertIn("IMAGE-KEY FAIL computed=", proc.stdout)


if __name__ == "__main__":
    unittest.main()

