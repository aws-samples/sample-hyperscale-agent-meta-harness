"""Issue 734: the Rust Lambda build of `scripts/lib/deploy.py` gives the same bytes for the same tree in another root.

The same tree gave two deployment digests on two updates while its image and config digests matched; every bootstrap that differs
is a new CDK asset and an update of the stacks that hold it. The trigger is a path the compiler embeds: the panic locations of the
registry sources under CARGO_HOME and of the generated files under the target directory, which a deploy keeps inside the checkout
(`<root>/target/deploy/<account>-<region>`). `build_lambda` hands `cargo lambda build` the deploy's environment without the variables
that change what the compiler emits (`agentd_build.STRIPPED` and every `CARGO_TARGET_<triple>_RUSTFLAGS`), with `CARGO_INCREMENTAL=0`
and `CARGO_BUILD_RUSTFLAGS` holding `--remap-path-prefix=<checkout>=/src` and `--remap-path-prefix=<CARGO_HOME>=/cargo-home`. Not
RUSTFLAGS: cargo-lambda adds its `target-cpu` as the cargo config value `build.rustflags`, which a RUSTFLAGS variable replaces and
CARGO_BUILD_RUSTFLAGS joins.

A stand-in cargo records the environment `build_lambda` gives it. With `cargo` on PATH, a tiny crate (a panic in a dependency of a
directory source inside its CARGO_HOME, and a panic in code its build script writes to OUT_DIR) is built in two roots, each with its
own CARGO_HOME, with that environment: the binaries are byte-equal, and built without the remaps they differ (TRIGGER PRESENT). No
network and no registry: the dependency comes from a directory source the test writes. `TwoHomesBuild` builds one checkout at one target
directory path with two CARGO_HOME copies of that source, so CARGO_HOME alone is the trigger.

With I734_REAL_BUILD=1, `RealLambdaBuild` builds the package research-api of this checkout (the research-api and research-job Lambdas,
whose tree compiles C code) for the host in two CARGO_HOME folders, without and with the settings; it runs `cargo fetch --locked` once.

  python3 -m unittest discover -s scripts/tests -p test_i734_lambda_repro.py
  I734_REAL_BUILD=1 python3 -m unittest discover -s scripts/tests -p test_i734_lambda_repro.py -k real_lambda
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import subprocess  # nosec B404: tests start cargo with argument lists, never a shell
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(REPO / "scripts" / "lib"))
sys.path.insert(0, str(HERE))
import deploy  # noqa: E402
import selection_fixture as sf  # noqa: E402

STAND_IN = """#!{python}
import json, os, sys
with open({record!r}, "w", encoding="utf-8") as f:
    json.dump({{"argv": sys.argv[1:], "cwd": os.getcwd(), "env": dict(os.environ)}}, f)
sys.exit(3)
"""

# What cargo-lambda 1.9.2 adds to a release build (crates/cargo-lambda-build/src/lib.rs), with a CPU every host has.
LAMBDA_CONFIG = 'build.rustflags=["-C", "target-cpu=generic"]'
# The variables that would set rustc's flags beside or in place of the Lambda build's own.
FLAG_VARIABLES = ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER")

TINY_MAIN = """include!(concat!(env!("OUT_DIR"), "/gen.rs"));

fn main() {
    let n = std::env::args().count();
    if n == 9 {
        panic!("tiny {n}")
    }
    println!("{}", dep::check(gen(n)));
}
"""

TINY_BUILD = """fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("gen.rs"), "pub fn gen(n: usize) -> usize { if n == 7 { panic!(\\"gen {n}\\") } n }\\n").unwrap();
}
"""

DEP_LIB = 'pub fn check(n: usize) -> usize {\n    if n == 11 {\n        panic!("dep {n}")\n    }\n    n + 1\n}\n'


def checkout_remaps(root: Path) -> list[str]:
    """The remaps of the checkout `root` as `deploy.lambda_build_env` writes them: its own spelling, then its physical path when that differs
."""
    return [f"--remap-path-prefix={p}=/src" for p in dict.fromkeys((str(root.absolute()), str(root.resolve())))]


def ordered(pairs: list[tuple[str, str]]) -> list[str]:
    """`(path, to)` remaps in the order rustc needs them: the shorter prefix first, so the longer one, applied last, wins."""
    return [f"--remap-path-prefix={path}={to}" for path, to in sorted(pairs, key=lambda p: len(p[0]))]


class LambdaBuildCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="i734-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.calls = 0

    def recorded_build(self, root: Path, home: Path, **extra: str) -> dict:
        """Runs `Deployer.build_lambda` of a deploy rooted at `root` against the stand-in cargo; returns what the stand-in saw."""
        self.calls += 1
        record = self.tmp / f"record-{self.calls}.json"
        stand_in = self.tmp / f"stand-in-cargo-{self.calls}"
        stand_in.write_text(STAND_IN.format(python=sys.executable, record=str(record)))
        stand_in.chmod(0o755)
        env = {k: v for k, v in os.environ.items() if k not in FLAG_VARIABLES and not k.startswith("CARGO_TARGET_")}
        env.update(DEPLOY_ROOT=str(root), DEPLOY_CARGO_BIN=str(stand_in), DEPLOY_CARGO_SLOT="", CARGO_HOME=str(home),
                   HAMH_ACCOUNTS_FILE=str(sf.ACCOUNTS), HAMH_AWS_PROFILE="history-profile")
        env.update(extra)
        with mock.patch.dict(os.environ, env, clear=True):
            d = deploy.Deployer("direct")
            with self.assertRaises(deploy.Fail) as caught:
                d.build_lambda()
        self.assertEqual(caught.exception.step, "lambda-build")
        self.assertTrue(record.is_file(), "the stand-in cargo ran")
        seen = json.loads(record.read_text(encoding="utf-8"))
        self.assertEqual(seen["argv"][:2], ["lambda", "build"])
        return seen


class StandInCargo(LambdaBuildCase):
    def test_i734_the_lambda_build_gets_both_remaps_no_incremental_and_none_of_the_callers_flags(self) -> None:
        root, home = self.tmp / "a" / "checkout", self.tmp / "a" / "cargo-home"
        root.mkdir(parents=True)
        home.mkdir(parents=True)
        seen = self.recorded_build(root, home, RUSTFLAGS="-C debug-assertions=on", RUSTC_WRAPPER="sccache",
                                   RUSTC_WORKSPACE_WRAPPER="sccache", CARGO_ENCODED_RUSTFLAGS="-Copt-level=1",
                                   CARGO_BUILD_RUSTFLAGS="--cfg caller", CARGO_INCREMENTAL="1",
                                   CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="--cfg caller_target")["env"]
        for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
                     "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS"):
            self.assertFalse(name in seen, f"{name}={seen.get(name)!r} of the caller reached the Lambda build")
        self.assertEqual(seen.get("CARGO_INCREMENTAL"), "0")
        flags = seen.get("CARGO_BUILD_RUSTFLAGS", "").split()
        self.assertIn(f"--remap-path-prefix={root}=/src", flags)
        self.assertIn(f"--remap-path-prefix={home}=/cargo-home", flags)
        self.assertNotIn("--cfg", flags, "the caller's CARGO_BUILD_RUSTFLAGS is replaced, not joined")
        # The selection and the target directory stay what the cases of test_deploy.py hold them to.
        self.assertEqual(seen["HAMH_AWS_PROFILE"], "history-profile")
        self.assertTrue(seen["CARGO_TARGET_DIR"].startswith(str(root / "target" / "deploy")), seen["CARGO_TARGET_DIR"])

    def test_i734_a_prefix_with_whitespace_is_left_out_and_said(self) -> None:
        # CARGO_BUILD_RUSTFLAGS is split on whitespace: such a prefix would break every rustc call, so it is left out and the deploy says so.
        root, home = self.tmp / "b" / "checkout", self.tmp / "b" / "cargo home"
        root.mkdir(parents=True)
        home.mkdir(parents=True)
        out: list[str] = []
        with mock.patch.object(deploy, "say", out.append):
            seen = self.recorded_build(root, home)["env"]
        self.assertEqual(seen.get("CARGO_BUILD_RUSTFLAGS", "").split(), checkout_remaps(root))
        self.assertTrue(any("CARGO_HOME" in line and "whitespace" in line for line in out), out)

    def test_i734_a_checkout_reached_through_a_link_is_remapped_under_both_spellings(self) -> None:
        # cargo reads the sources at the physical path of the working folder, while CARGO_TARGET_DIR (and the OUT_DIR of every build
        # script under it) keeps the deploy's own spelling of the root.
        real, home = self.tmp / "d" / "real", self.tmp / "d" / "cargo-home"
        real.mkdir(parents=True)
        home.mkdir(parents=True)
        link = self.tmp / "d" / "checkout"
        link.symlink_to(real, target_is_directory=True)
        flags = self.recorded_build(link, home)["env"].get("CARGO_BUILD_RUSTFLAGS", "").split()
        for path in (link, real.resolve()):
            self.assertIn(f"--remap-path-prefix={path}=/src", flags)
        self.assertIn(f"--remap-path-prefix={home}=/cargo-home", flags)

    def test_i734_the_longer_prefix_is_remapped_last_so_a_cargo_home_inside_the_checkout_keeps_its_own(self) -> None:
        # rustc applies the last --remap-path-prefix that matches: with CARGO_HOME inside the checkout, the CARGO_HOME remap must come after the checkout's.
        root = self.tmp / "e" / "checkout"
        home = root / ".cargo"
        home.mkdir(parents=True)
        flags = self.recorded_build(root, home)["env"].get("CARGO_BUILD_RUSTFLAGS", "").split()
        spellings = [(p, "/src") for p in dict.fromkeys((str(root), str(root.resolve())))]
        self.assertEqual(flags, ordered([*spellings, (str(home), "/cargo-home")]))
        self.assertEqual(flags[-1], f"--remap-path-prefix={home}=/cargo-home")
        outer = self.tmp / "f" / "cargo-home"
        inner = outer / "work" / "checkout"
        inner.mkdir(parents=True)
        flags = self.recorded_build(inner, outer)["env"].get("CARGO_BUILD_RUSTFLAGS", "").split()
        spellings = [(p, "/src") for p in dict.fromkeys((str(inner), str(inner.resolve())))]
        self.assertEqual(flags, ordered([(str(outer), "/cargo-home"), *spellings]))
        self.assertEqual(flags[0], f"--remap-path-prefix={outer}=/cargo-home")


def tiny_root(base: Path) -> tuple[Path, Path]:
    """A checkout with the tiny crate and a CARGO_HOME whose directory source holds its one dependency."""
    root, home = base / "checkout", base / "cargo-home"
    (root / "src").mkdir(parents=True)
    vendor = home / "registry" / "src" / "local" / "dep-0.1.0"
    (vendor / "src").mkdir(parents=True)
    (vendor / "Cargo.toml").write_text('[package]\nname = "dep"\nversion = "0.1.0"\nedition = "2021"\n')
    (vendor / "src" / "lib.rs").write_text(DEP_LIB)
    (vendor / ".cargo-checksum.json").write_text(json.dumps({"files": {}, "package": hashlib.sha256(b"dep").hexdigest()}))
    (home / "config.toml").write_text(f'[source.crates-io]\nreplace-with = "local"\n\n[source.local]\ndirectory = "{vendor.parent}"\n\n'
                                      '[net]\noffline = true\n')
    (root / "Cargo.toml").write_text('[package]\nname = "tiny"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\ndep = "0.1.0"\n\n'
                                     "[profile.release]\nstrip = true\n")
    (root / "build.rs").write_text(TINY_BUILD)
    (root / "src" / "main.rs").write_text(TINY_MAIN)
    return root, home


@unittest.skipUnless(shutil.which("cargo"), "cargo is not on PATH: the real two-root build cannot run")
class TwoRootsBuild(LambdaBuildCase):
    """The real compiler, the environment `build_lambda` makes, two roots."""

    def build(self, root: Path, env: dict, target: Path) -> tuple[str, str]:
        env = dict(env, CARGO_TARGET_DIR=str(target))
        proc = subprocess.run(["cargo", "build", "--release", "--offline", "-v", "--config", LAMBDA_CONFIG], cwd=root, env=env,  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool; B607: bare name of a standard tool such as git, bash, grep or uv looked up on PATH, as the scripts under test do
                              capture_output=True, text=True, timeout=600)
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        return hashlib.sha256((target / "release" / "tiny").read_bytes()).hexdigest(), proc.stderr

    def test_i734_one_tree_built_in_two_roots_gives_equal_binaries_and_without_the_remap_differs(self) -> None:
        roots = [tiny_root(self.tmp / name) for name in ("a", "b")]
        envs = [self.recorded_build(root, home)["env"] for root, home in roots]
        plain = []
        for (root, _), env in zip(roots, envs):
            bare = {k: v for k, v in env.items() if k not in FLAG_VARIABLES}
            plain.append(self.build(root, bare, root / "target" / "plain")[0])
        self.assertNotEqual(plain[0], plain[1], "the trigger: without a remap the two roots give two binaries")
        print(f"TRIGGER PRESENT a={plain[0][:12]} b={plain[1][:12]}")
        built = [self.build(root, env, Path(env["CARGO_TARGET_DIR"]))[0] for (root, _), env in zip(roots, envs)]
        self.assertEqual(built[0], built[1], "one tree in two roots, built with the Lambda build's environment")
        print(f"EQUAL a={built[0][:12]} b={built[1][:12]}")

    def test_i734_cargo_lambdas_target_cpu_still_reaches_rustc_beside_the_remaps(self) -> None:
        root, home = tiny_root(self.tmp / "c")
        env = self.recorded_build(root, home)["env"]
        _, log = self.build(root, env, Path(env["CARGO_TARGET_DIR"]))
        line = next((ln for ln in log.splitlines() if "--crate-name tiny" in ln and "src/main.rs" in ln), "")
        self.assertIn("target-cpu=generic", line, "the --config build.rustflags of cargo-lambda reached rustc")
        self.assertIn(f"--remap-path-prefix={root}=/src", line)
        self.assertIn(f"--remap-path-prefix={home}=/cargo-home", line)


def second_home(home: Path, other: Path) -> Path:
    """A copy of the tiny crate's CARGO_HOME `home` at `other`, its directory source pointing at its own copy of the dependency."""
    shutil.copytree(home, other)
    config = (home / "config.toml").read_text()
    (other / "config.toml").write_text(config.replace(str(home), str(other)))
    return other


def set_aside(target: Path, label: str) -> Path:
    """Renames the target directory `target` out of the way, so the next build starts cold at the same path and nothing is deleted."""
    aside = target.with_name(f"{target.name}.{label}")
    target.rename(aside)
    return aside


@unittest.skipUnless(shutil.which("cargo"), "cargo is not on PATH: the two-home build cannot run")
class TwoHomesBuild(LambdaBuildCase):
    """One checkout, one target directory path, two CARGO_HOME folders that hold the same directory source: CARGO_HOME alone is the trigger."""

    build = TwoRootsBuild.build

    def test_i734_one_checkout_built_with_two_cargo_homes_differs_without_the_settings_and_is_equal_with_them(self) -> None:
        root, home_a = tiny_root(self.tmp / "one")
        home_b = second_home(home_a, self.tmp / "other-cargo-home")
        envs = [self.recorded_build(root, home)["env"] for home in (home_a, home_b)]
        target = Path(envs[0]["CARGO_TARGET_DIR"])
        self.assertEqual(target, Path(envs[1]["CARGO_TARGET_DIR"]), "both builds use one target directory path")
        hashes: dict[str, list[str]] = {"plain": [], "built": []}
        for kind in ("plain", "built"):
            for label, env in zip("ab", envs):
                if kind == "plain":
                    env = {k: v for k, v in env.items() if k not in FLAG_VARIABLES}
                hashes[kind].append(self.build(root, env, target)[0])
                set_aside(target, f"{kind}-{label}")
        plain, built = hashes["plain"], hashes["built"]
        self.assertNotEqual(plain[0], plain[1], "the trigger: without the settings two CARGO_HOME folders give two binaries")
        print(f"TRIGGER PRESENT a={plain[0][:12]} b={plain[1][:12]}")
        self.assertEqual(built[0], built[1], "one checkout and two CARGO_HOME folders, built with the Lambda build's environment")
        print(f"EQUAL a={built[0][:12]} b={built[1][:12]}")


REAL_BINS = ("research-api", "research-job")
# What a home of the real build takes from the session's CARGO_HOME: the registry index, the downloaded crates and its config, never a credentials file.
HOME_PARTS = (("registry", "index"), ("registry", "cache"), ("config.toml",), ("config",))


def strings_with(data: bytes, needle: str, limit: int = 10) -> list[str]:
    """Up to `limit` printable strings of `data` that hold `needle`, each cut to start where `needle` does (at most 200 characters)."""
    found = []
    for run in re.findall(rb"[\x20-\x7e]{4,}", data):
        at = run.find(needle.encode())
        if at >= 0:
            found.append(run[at:at + 200].decode("ascii"))
            if len(found) == limit:
                break
    return found


@unittest.skipUnless(os.environ.get("I734_REAL_BUILD") == "1", "set I734_REAL_BUILD=1 to build the real package research-api four times")
class RealLambdaBuild(LambdaBuildCase):
    """The package research-api of this checkout (two of the five Lambdas; its tree compiles the C code of aws-lc-sys and ring), built for
    the host by cargo four times at one target directory path: two CARGO_HOME folders, each without and with the Lambda build's settings.
    Once the variable is set a step that fails fails the test; it never skips."""

    def cargo(self, args: list[str], env: dict) -> None:
        self.assertTrue(shutil.which("cargo"), "I734_REAL_BUILD=1 needs cargo on PATH")
        proc = subprocess.run(["cargo", *args], cwd=REPO, env=env, capture_output=True, text=True, timeout=3600)  # nosec B603: argument list, no shell, program under test that is the interpreter, a repository script or a standard tool; B607: bare name of a standard tool such as git, bash, grep or uv looked up on PATH, as the scripts under test do
        self.assertEqual(proc.returncode, 0, f"cargo {' '.join(args)}: {proc.stdout[-4000:]}{proc.stderr[-4000:]}")

    def homes(self) -> list[Path]:
        """Two new CARGO_HOME folders with what `cargo fetch --locked` left in the session's own."""
        self.cargo(["fetch", "--locked"], dict(os.environ))
        source = Path(deploy.agentd_build.cargo_home(os.environ))
        homes = []
        for name in ("cargo-home-a", "cargo-home-b"):
            home = self.tmp / name
            home.mkdir()
            for part in HOME_PARTS:
                src = source.joinpath(*part)
                if src.is_dir():
                    shutil.copytree(src, home.joinpath(*part))
                elif src.is_file():
                    shutil.copy2(src, home.joinpath(*part))
            self.assertTrue((home / "registry" / "cache").is_dir(), f"cargo fetch left no registry/cache in {source}")
            homes.append(home)
        return homes

    def test_i734_real_lambda_research_api_in_two_cargo_homes_differs_without_the_settings_and_is_equal_with_them(self) -> None:
        homes = self.homes()
        target = self.tmp / "target"
        envs = [dict(self.recorded_build(REPO, home)["env"], CARGO_TARGET_DIR=str(target)) for home in homes]
        sums: dict[tuple[str, str], list[str]] = {}
        paths: dict[str, list[Path]] = {name: [] for name in REAL_BINS}
        for kind in ("plain", "built"):
            for label, env in zip("ab", envs):
                if kind == "plain":
                    env = {k: v for k, v in env.items() if k not in FLAG_VARIABLES}
                self.cargo(["build", "--release", "--locked", "--offline", "-p", "research-api", "--config", LAMBDA_CONFIG], env)
                aside = set_aside(target, f"{kind}-{label}")
                for name in REAL_BINS:
                    binary = aside / "release" / name
                    sums.setdefault((kind, name), []).append(hashlib.sha256(binary.read_bytes()).hexdigest())
                    if kind == "built":
                        paths[name].append(binary)
        for name in REAL_BINS:
            a, b = sums[("plain", name)]
            print(f"{'TRIGGER PRESENT' if a != b else 'NO TRIGGER'} {name} a={a[:12]} b={b[:12]}")
        for name in REAL_BINS:
            a, b = sums[("built", name)]
            print(f"{'EQUAL' if a == b else 'DIFFER'} {name} a={a[:12]} b={b[:12]}")
            if a != b:
                for home, binary in zip(homes, paths[name]):
                    print(f"{name} {home.name} strings holding its CARGO_HOME: {strings_with(binary.read_bytes(), str(home)) or 'none'}")
        for name in REAL_BINS:
            self.assertNotEqual(*sums[("plain", name)], f"the trigger: without the settings two CARGO_HOME folders give two {name} binaries")
            self.assertEqual(*sums[("built", name)], f"{name}: one checkout and two CARGO_HOME folders, built with the Lambda build's environment")


if __name__ == "__main__":
    unittest.main()
