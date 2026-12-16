"""Shared support for the tests of the full setup.

`FullBase` extends `SetupBase` of test_setup_script.py with what the full path needs and the client-only path does not:

- a git checkout of the repository's own `setup.sh` and `scripts/setup/` (plus stand-in templates), because the full path archives `HEAD` and
  reads its helper files from the folder it runs from;
- the stand-in AWS CLI of setup_fake_aws.py first on PATH, a scenario file the tests rewrite between runs and a log of every call;
- a PATH that also holds the few extra system tools the full path uses (date, sleep);
- a stand-in that holds setup in a pause until the one signal of a test has come.
- a stand-in that holds one call of the AWS CLI while setup stops, so that a test can send further signals there (`HELD_CALL`, `held_call`).
- a stand-in that makes a throttled call again as the AWS CLI does, for the tests of what a stop leaves to the CLI (`CLI_TRIES`, `cli_with_its_own_tries`).

Nothing here is a test. Standard library only.
"""

from __future__ import annotations

import json
import os
import platform
import shlex
import shutil
import signal
import subprocess  # nosec B404: tests start git and the scripts under test with argument lists, never a shell
import sys
from pathlib import Path
from types import SimpleNamespace

import setup_fake_aws
from setup_waits import GroupProcess, limit, wait_for
from test_setup_script import BASH, REPO, SCRIPT, STUB_HAM, SYSTEM_TOOLS, SetupBase

FULL_TOOLS = SYSTEM_TOOLS + ["date", "sleep", "uniq", "mktemp", "rm", "rmdir", "gzip"]  # mktemp, rm and rmdir are used by scripts/setup/empty-bucket.sh for its own temporary files; gzip reads the header of a transcript chunk (issue 1383)
# The key of the client the runner builds for the machine the tests run on (cl_platform of scripts/setup/client.sh gives the same).
HOST_PLATFORM = {("Darwin", "arm64"): "darwin-arm64", ("Linux", "x86_64"): "linux-amd64", ("Linux", "aarch64"): "linux-arm64",
                 ("Linux", "arm64"): "linux-arm64"}.get((platform.system(), platform.machine()), "linux-amd64")
# The operator tool the runner builds beside the client: it logs its calls like the stand-in client and answers --version.
STUB_ADMIN = "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"${STUB_LOG:?}/ham-admin.log\"\necho 'ham-admin v9.99'\n"
TEMPLATE_RUNNER = "AWSTemplateFormatVersion: '2010-09-09'\nDescription: stand-in for infra/setup-runner.yaml\nResources: {}\n"

# The calls that change the account (the tests assert that a refused or cancelled setup made none). A disabled EventBridge rule is one of them:
# teardown disables the rules of the stacks it deletes, and a test that says that nothing of a stack was changed has to see such a call.
MUTATING = {("cloudformation", "deploy"), ("cloudformation", "delete-stack"), ("s3api", "put-object"), ("s3api", "delete-objects"),
            ("codebuild", "start-build"), ("s3", "rm"), ("events", "disable-rule")}


def normalize(args: list) -> list:
    """The call without the global options --profile and --region (and their values)."""
    out, skip = [], False
    for a in args:
        if skip:
            skip = False
        elif a in ("--profile", "--region"):
            skip = True
        else:
            out.append(a)
    return out


def is_mutating(args: list) -> bool:
    n = normalize(args)
    if tuple(n[:2]) in MUTATING:
        return True
    if n[:2] == ["s3", "cp"] and len(n) >= 4 and n[3].startswith("s3://"):
        return True
    return False


def golden_accounts(region: str = "us-east-1", account: str | None = None, operator: tuple[str, str] | None = ("user", "setup-test")) -> bytes:
    """The account file the generator must write for the stand-in account (the fixture holds {account} so that no account id is committed).
    `operator` is the (kind, name) of the identity the stand-in's `sts get-caller-identity` answers with (the IAM user setup-test), which the file names as its
    operator; None is the file of a generator that was not given the caller (the entry has no `operator`)."""
    text = (REPO / "fixtures" / "setup" / "aws" / f"accounts-expected-{region}.json").read_text()
    if operator is not None:
        marker = '      "role": "active",\n'
        assert marker in text
        text = text.replace(marker, marker + f'      "operator": {{"kind": "{operator[0]}", "name": "{operator[1]}"}},\n', 1)
    return text.replace("{account}", account or setup_fake_aws.ACCOUNT).encode()

# A stand-in for a program setup starts (`sleep`, the pause between two looks; `mv`, which puts the receipt in place; `aws`, the stand-in AWS CLI itself).
# Until it is armed it is the real program. Armed (the file {armed} exists, the call log of the stand-in AWS CLI holds {word}, or its own arguments hold {own}),
# and only the first time, it takes the default answer to SIGINT, then says that it waits, and holds setup where it is until a signal ends it (after {hold}
# seconds it is the real program after all). So the one signal of a test finds setup at a known place, waiting for a program that the signal ends. Where the
# signal finds setup otherwise is a matter of the machine's speed, and bash 5.2 itself can drop a signal that comes while it starts or collects a command
# substitution, with or without a handler: setup runs command substitutions right after each look of its loops, so a test that sends its one signal there can
# see setup go on. Every test that sends a signal to setup holds it this way first (test_setup_b804_lock_left.py, SignalHoldCase, pins that).
HELD_PROGRAM = """import os
import signal
import sys
import time

REAL = {real!r}
CALLS = {calls!r}
armed = (os.path.exists({armed!r}) or bool(CALLS and os.path.exists(CALLS) and {word!r} in open(CALLS, encoding="utf-8").read())
         or bool({own!r} and {own!r} in sys.argv[1:]))
if armed:
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    try:
        os.close(os.open({waiting!r}, os.O_CREAT | os.O_EXCL | os.O_WRONLY))
        time.sleep({hold!r})
    except FileExistsError:
        pass
os.execv(REAL, [REAL] + sys.argv[1:])
"""
# The stand-in starts through /bin/sh like every other stand-in of these tests: a first line that names the interpreter's own path cannot start for a path with
# a blank, or for a long one under an older kernel.
HELD_STUB = "#!/bin/sh\nexec {python} -I {program} \"$@\"\n"

# A second stand-in for `aws`, for the tests of a setup that is stopping (test_setup_stop_signals.py). It holds ONE call of the test's choosing: the first call
# whose arguments hold every word of {words}, once the file {armed} exists when one is named. Every other call is the stand-in AWS CLI of the test.
#   at      before     the call is held before the account sees it
#           taken      the account takes the call first (the stand-in AWS CLI runs to its end), and its answer is held back
#           delivered  the account takes the call and the answer is written out; the program that made the call still waits for its end
#   until   signal     like HELD_PROGRAM: the default answer to SIGINT, SIGTERM and SIGHUP, and a signal ends the hold (and the call)
#           go         the stand-in keeps the answer to signals it was started with, as the AWS CLI does (a program started while its parent ignores a signal
#                      ignores it too), and holds until the file {go} exists: the test sends its further signals meanwhile
#           limit      an account that does not answer: with the AWS CLI's own time limits among the arguments (--cli-connect-timeout, --cli-read-timeout)
#                      the call ends at once the way the AWS CLI ends when its read limit runs out (the seconds are not waited); without them it holds
# The file {waiting} is written when the hold begins; it holds the two limits and AWS_MAX_ATTEMPTS as the call carried them (one line, blanks between; `-` for
# one that is missing). After {hold} seconds a hold ends by itself, as the hold of HELD_PROGRAM does.
HELD_CALL = """import os
import signal
import subprocess
import sys
import time

REAL = {real!r}
ARGS = sys.argv[1:]
WORDS = {words!r}
ARMED = {armed!r}
WAITING = {waiting!r}
GO = {go!r}
AT = {at!r}
UNTIL = {until!r}
mine = all(word in ARGS for word in WORDS) and (not ARMED or os.path.exists(ARMED))
if mine:
    try:
        os.close(os.open(WAITING + ".first", os.O_CREAT | os.O_EXCL | os.O_WRONLY))
    except FileExistsError:
        mine = False
if not mine:
    os.execv(REAL, [REAL] + ARGS)


def option(name):
    return ARGS[ARGS.index(name) + 1] if name in ARGS[:-1] else "-"


answer = None
if AT != "before":
    answer = subprocess.run([REAL] + ARGS, stdin=subprocess.DEVNULL, capture_output=True, check=False)
    if AT == "delivered":
        os.write(1, answer.stdout)
        os.write(2, answer.stderr)
if UNTIL == "signal":
    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, signal.SIG_DFL)
limits = (option("--cli-connect-timeout"), option("--cli-read-timeout"), os.environ.get("AWS_MAX_ATTEMPTS", "-"))
with open(WAITING + ".part", "w", encoding="utf-8") as note:
    note.write(" ".join(limits) + "\\n")
os.rename(WAITING + ".part", WAITING)
if UNTIL == "limit" and "-" not in limits[:2]:
    sys.stderr.write('\\nRead timeout on endpoint URL: "https://ssm.us-east-1.amazonaws.com/"\\n')
    sys.exit(255)
end = time.monotonic() + {hold!r}
while time.monotonic() < end and not (UNTIL == "go" and os.path.exists(GO)):
    time.sleep(0.02)
if answer is None:
    os.execv(REAL, [REAL] + ARGS)
if AT == "taken":
    os.write(1, answer.stdout)
    os.write(2, answer.stderr)
sys.exit(answer.returncode)
"""

# A third stand-in for `aws`, for the tests of what a stopping setup leaves to the AWS CLI (test_setup_stop_signals.py). The stand-in AWS CLI of the tests
# answers every call once and never tries again by itself. The AWS CLI makes a call again that the account answers with a throttling error, as often as its
# setting allows: AWS_MAX_ATTEMPTS when the environment of the call names it, else its own default (`tries` of the stand-in). This stand-in plays that one habit and
# nothing else of the CLI: it hands the call to the stand-in behind it, and again while the answer is a throttling error and a try is left. It waits no time
# between two tries. For each call it was given it writes one JSON line into {log}: `tries` it made, `named` (AWS_MAX_ATTEMPTS as the call carried it, `-`
# when the call carried none) and `args`.
CLI_TRIES = """import json
import os
import subprocess
import sys

REAL = {real!r}
ARGS = sys.argv[1:]
THROTTLED = ("(ThrottlingException)", "(Throttling)", "(TooManyRequestsException)", "(RequestLimitExceeded)")
named = os.environ.get("AWS_MAX_ATTEMPTS", "")
tries = int(named) if named.isdigit() and int(named) > 0 else {tries!r}
made = 0
while True:
    made += 1
    answer = subprocess.run([REAL] + ARGS, capture_output=True, check=False)
    if answer.returncode == 0 or made >= tries or not any(code in answer.stderr.decode("utf-8", "replace") for code in THROTTLED):
        break
with open({log!r}, "a", encoding="utf-8") as note:
    note.write(json.dumps({{"tries": made, "named": named or "-", "args": ARGS}}) + "\\n")
os.write(1, answer.stdout)
os.write(2, answer.stderr)
sys.exit(answer.returncode)
"""


# ---- two signals in the same moment ---------------------------------------------------------------------------------
# A process that is stopped takes no signal; the signals it gets meanwhile are all due at once when it goes on. That makes the moment in which
# two signals reach a program together, which a test can otherwise only draw (test_setup_stop_signals.py: Ctrl-C with a hang-up).
def is_stopped(pid: int) -> bool:
    """Whether the process is stopped, read from `ps`."""
    listing = subprocess.run(["ps", "-o", "state=", "-p", str(pid)], capture_output=True, text=True, check=False, timeout=limit(60))  # nosec B603: argument list, no shell; B607: bare name of ps looked up on PATH, as the system has it
    return listing.stdout.strip().startswith("T")


def signals_while_stopped(pid: int, *numbers: int, group: bool = False, stop: bool = True) -> None:
    """Stops the process `pid` (with `group`, its whole process group), waits until `ps` shows it stopped, sends it `numbers` and lets it go on.
    `stop=False` is for a program that stops itself: only the wait and the signals."""
    send = os.killpg if group else os.kill
    if stop:
        send(pid, signal.SIGSTOP)
    wait_for(lambda: is_stopped(pid), 60.0, f"process {pid} to stop")
    for number in (*numbers, signal.SIGCONT):
        send(pid, number)


def run_script_that_stops_itself(argv: list, *numbers: int) -> tuple:
    """Starts `argv`, a script that gets a STOP signal from a process it started, in a session of its own; sends the script's own shell `numbers` while it
    is stopped and lets it go on. Only that shell gets them: what it started lives on, so the shell still waits for it when the signals are due. When the
    script has ended, whatever it left in its session is ended too. Answers its wait status (minus the signal's number when a signal ended it), what it
    printed and its error text."""
    proc = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)  # nosec B603: argument list, no shell
    try:
        signals_while_stopped(proc.pid, *numbers, stop=False)
        proc.wait(timeout=limit(60))
    finally:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        out, err = proc.communicate(timeout=limit(60))
    return proc.returncode, out, err


class FullBase(SetupBase):
    """A fake home, a git checkout of setup.sh and the helpers, and the stand-in AWS CLI with its world."""

    ACCOUNT = setup_fake_aws.ACCOUNT
    ENDPOINT = setup_fake_aws.ENDPOINT
    REGION = "us-east-1"
    ARGS = ("--full", "--profile", "work", "--region", "us-east-1", "--yes", "--acknowledge-costs")

    def link_system_tools(self, without: tuple = ()) -> None:
        self.sysbin.mkdir(exist_ok=True)
        for name in FULL_TOOLS:
            link = self.sysbin / name
            if name in without:
                if link.is_symlink():
                    link.unlink()
                continue
            real = shutil.which(name)
            if real and not link.exists():
                link.symlink_to(real)

    def setUp(self) -> None:
        super().setUp()
        real_git = shutil.which("git")
        self.assertTrue(real_git, "the full-setup tests need a real git")
        (self.stub / "git").unlink()
        (self.stub / "git").symlink_to(real_git)
        setup_fake_aws.install(self.stub)
        self.state = self.tmp / "awsstate"
        self.scenario_path = self.tmp / "scenario.json"
        self.client_file = self.tmp / "client-body"
        self.client_file.write_text(STUB_HAM)
        self.admin_file = self.tmp / "admin-body"
        self.admin_file.write_text(STUB_ADMIN)
        self.scenario: dict = {}
        self.set_scenario(client_file=str(self.client_file), admin_file=str(self.admin_file), bootstrap_present=True)
        self.repo = self.make_checkout()
        self.bucket = f"hamh-setup-{self.ACCOUNT}-{self.REGION}"

    # ---- the checkout ------------------------------------------------------------------------------
    def git(self, *args: str, cwd: Path | None = None) -> str:
        env = dict(os.environ, GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="Setup Test", GIT_AUTHOR_EMAIL="setup@test.invalid",
                   GIT_COMMITTER_NAME="Setup Test", GIT_COMMITTER_EMAIL="setup@test.invalid")
        p = subprocess.run(["git", *args], cwd=str(cwd or self.repo), capture_output=True, text=True, env=env, timeout=limit(60))  # nosec B603: argument list, no shell; B607: bare name of git looked up on PATH as the scripts under test do
        self.assertEqual(p.returncode, 0, p.stderr)
        return p.stdout.strip()

    def make_checkout(self) -> Path:
        repo = self.tmp / "checkout"
        (repo / "scripts").mkdir(parents=True)
        (repo / "infra").mkdir()
        shutil.copy2(SCRIPT, repo / "setup.sh")
        helpers = REPO / "scripts" / "setup"
        if helpers.is_dir():
            shutil.copytree(helpers, repo / "scripts" / "setup")
        (repo / "infra" / "setup-runner.yaml").write_text(TEMPLATE_RUNNER)
        (repo / "engine" / "policy").mkdir(parents=True)
        (repo / "engine" / "policy" / "cdk-bootstrap-template.pin").write_text(f"# stand-in pin\nawsCdk=2.0.0\nsha256={setup_fake_aws.BOOTSTRAP_SHA}\n")
        (repo / "README.md").write_text("stand-in repository\n")
        self.git("init", "-q", cwd=repo)
        self.git("add", "-A", cwd=repo)
        self.git("commit", "-q", "-m", "stand-in checkout", cwd=repo)
        return repo

    def commit_more(self, name: str = "CHANGES.md") -> str:
        (self.repo / name).write_text("another commit\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", f"add {name}")
        return self.commit()

    def commit(self) -> str:
        return self.git("rev-parse", "HEAD")

    # ---- the stand-in AWS CLI ----------------------------------------------------------------------
    def set_scenario(self, **kw) -> None:
        self.scenario.update(kw)
        self.scenario_path.write_text(json.dumps(self.scenario))

    def env(self, **extra: str) -> dict:
        e = super().env(FAKE_AWS_STATE=str(self.state), FAKE_AWS_SCENARIO=str(self.scenario_path), HAMH_SETUP_POLL_SECONDS="0", HAMH_SETUP_LOCK_SETTLE_SECONDS="0",
                        # No pause before the look for active runs that follows the lock, and none between two such looks
                        HAMH_SETUP_RUN_SETTLE_SECONDS="0", HAMH_SETUP_RUN_POLL_SECONDS="0",
                        HAMH_SETUP_POLL_RETRIES="3", HAMH_SETUP_RETRY_SECONDS="0", GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1")
        e.update(extra)
        return e

    def run_full(self, *args: str, **env: str) -> subprocess.CompletedProcess:
        return self.run_setup(*args, script=self.repo / "setup.sh", **env)

    def popen(self, *args: str, **env: str) -> GroupProcess:
        """`setup.sh` with `args` in a process group of its own. A thread reads its output, and the group is ended when the test ends, whatever the outcome."""
        return GroupProcess([BASH, str(self.repo / "setup.sh"), *args], env=self.env(**env), cwd=str(self.tmp), case=self, name="setup.sh")

    def follow_started(self, proc: GroupProcess, seconds: float = 40.0) -> float:
        """Wait until setup.sh has asked CodeBuild about the build it started: from then on its Ctrl-C handler is in place. If setup.sh ended first, or the limit runs out,
        the test fails and the group is ended; a signal is never sent to a setup.sh that was not ready for it."""

        def looked() -> bool:
            try:
                return any(c[:2] == ["codebuild", "batch-get-builds"] for c in self.normalized_calls())
            except ValueError:  # the stand-in was writing its log line while it was read
                return False

        return proc.wait_ready(looked, seconds, "setup.sh to look at the build it started (its first codebuild batch-get-builds call)")

    # ----: holding setup where the one signal of a test finds it --------------------------------
    def held_program(self, name: str, *, word: str = "", own: str = "") -> tuple:
        """Puts the stand-in for the program `name` first on the PATH of setup (HELD_PROGRAM). It is armed by the file this returns first, by `word` in the call
        log of the stand-in AWS CLI, or by `own` among its own arguments. The second file is the one it writes when it waits. For `aws` the real program is the
        stand-in AWS CLI of the test, under another name."""
        if name == "aws":
            real = str((self.stub / "aws").rename(self.stub / "aws-of-the-test"))
        else:
            real = shutil.which(name)
        self.assertTrue(real, f"the test needs the real {name}")
        armed, waiting = (self.tmp / f"{name}-{mark}" for mark in ("armed", "waiting"))
        program = self.tmp / f"{name}-held.py"
        program.write_text(HELD_PROGRAM.format(real=real, armed=str(armed), calls=str(self.state / "calls.jsonl") if word else "", word=word, own=own,
                                               waiting=str(waiting), hold=limit(120)), encoding="utf-8")
        self.write_stub(name, HELD_STUB.format(python=shlex.quote(sys.executable), program=shlex.quote(str(program))))
        return armed, waiting

    def hold_in_the_pause(self, proc: GroupProcess, held: tuple, at: str = "the build") -> None:
        """Arms the stand-in for `sleep` (`held = self.held_program("sleep")`, made before setup starts) and waits until setup waits in it: the pause between two
        looks. The one signal of the test is sent then, when no look of setup and so no command substitution of bash is under way. The stand-in holds the first
        `sleep` that setup starts after it is armed: a test that arms it while setup waits for a delete (a stack, the versioned runtime endpoints) would hold the
        nap of the ticker there (setup_ticker_start of scripts/setup/lib.sh, setup's one `sleep` in the background, which runs only during those waits)."""
        armed, waiting = held
        armed.touch()
        proc.wait_ready(waiting.exists, 120.0, f"setup.sh to wait in the pause between two looks at {at}")

    def held_call(self, *words: str, at: str = "before", until: str = "go", armed: bool = False) -> SimpleNamespace:
        """Puts the stand-in HELD_CALL for `aws` first on the PATH of setup, in front of whatever stands there (the stand-in AWS CLI of the test, or an
        earlier stand-in of held_program or held_call, which then gets every call this one does not hold). It holds the first call whose arguments hold
        every one of `words`; with `armed` only once the test has made the file `.armed` of the answer. The answer names three files: `armed`, `waiting`
        (written when the hold begins; `limits()` reads the time limits and AWS_MAX_ATTEMPTS the held call carried) and `go` (ends a hold of `until="go"`)."""
        self.assertIn(at, ("before", "taken", "delivered"))
        self.assertIn(until, ("signal", "go", "limit"))
        n = sum(1 for p in self.tmp.glob("aws-call-*.py")) + 1
        real = str((self.stub / "aws").rename(self.stub / f"aws-behind-call-{n}"))
        hold = SimpleNamespace(armed=self.tmp / f"aws-call-{n}-armed", waiting=self.tmp / f"aws-call-{n}-waiting", go=self.tmp / f"aws-call-{n}-go")
        hold.limits = lambda: tuple(hold.waiting.read_text(encoding="utf-8").split())
        program = self.tmp / f"aws-call-{n}.py"
        program.write_text(HELD_CALL.format(real=real, words=tuple(words), armed=str(hold.armed) if armed else "", waiting=str(hold.waiting), go=str(hold.go),
                                            at=at, until=until, hold=limit(120)), encoding="utf-8")
        self.write_stub("aws", HELD_STUB.format(python=shlex.quote(sys.executable), program=shlex.quote(str(program))))
        return hold

    def cli_with_its_own_tries(self, tries: int = 3) -> Path:
        """Puts the stand-in CLI_TRIES for `aws` first on the PATH of setup, in front of whatever stands there: a call that the account answers with a
        throttling error is made again while a try is left (AWS_MAX_ATTEMPTS of the call, else `tries`). Answers the file of its notes: one JSON line
        for each call, with `tries` (made), `named` (AWS_MAX_ATTEMPTS of the call, or `-`) and `args`."""
        n = sum(1 for p in self.tmp.glob("aws-tries-*.py")) + 1
        real = str((self.stub / "aws").rename(self.stub / f"aws-behind-tries-{n}"))
        log = self.tmp / f"aws-tries-{n}.log"
        log.write_text("", encoding="utf-8")
        program = self.tmp / f"aws-tries-{n}.py"
        program.write_text(CLI_TRIES.format(real=real, tries=tries, log=str(log)), encoding="utf-8")
        self.write_stub("aws", HELD_STUB.format(python=shlex.quote(sys.executable), program=shlex.quote(str(program))))
        return log

    def world(self) -> dict:
        p = self.state / "world.json"
        return json.loads(p.read_text()) if p.is_file() else {}

    def open_world(self) -> setup_fake_aws.World:
        self.state.mkdir(parents=True, exist_ok=True)
        return setup_fake_aws.World(self.state, self.scenario_path)

    def s3_exists(self, key: str, bucket: str | None = None) -> bool:
        vs = self.world().get("versions", {}).get(bucket or self.bucket, {}).get(key)
        return bool(vs) and not vs[-1]["marker"]

    def s3_bytes(self, key: str, bucket: str | None = None) -> bytes:
        return (self.state / "s3" / (bucket or self.bucket) / key).read_bytes()

    def seed_object(self, key: str, body: bytes, bucket: str | None = None) -> None:
        w = self.open_world()
        w.put(bucket or self.bucket, key, body)
        w.save()

    def seed_build(self, status: str, env: dict, build_id: str | None = None) -> str:
        w = self.open_world()
        w.w["n_builds"] += 1
        bid = build_id or f"hamh-setup-runner-build:00000000-0000-4000-8000-a{w.w['n_builds']:011d}"
        w.w["builds"][bid] = {"status": status, "phase": "BUILD" if status == "IN_PROGRESS" else "COMPLETED", "polls": 0, "env": env, "log": []}
        w.save()
        return bid

    def calls(self) -> list:
        p = self.state / "calls.jsonl"
        if not p.is_file():
            return []
        return [json.loads(line)["args"] for line in p.read_text().splitlines() if line.strip()]

    def normalized_calls(self) -> list:
        return [normalize(c) for c in self.calls()]

    def mutations(self) -> list:
        return [c for c in self.calls() if is_mutating(c)]

    def count_calls(self, *words: str) -> int:
        return sum(1 for c in self.normalized_calls() if c[: len(words)] == list(words))

    def assert_order(self, *wanted: list) -> None:
        """Each list of words matches the start of a call, in this order (other calls may lie between them)."""
        calls = self.normalized_calls()
        at = 0
        for words in wanted:
            while at < len(calls) and calls[at][: len(words)] != list(words):
                at += 1
            self.assertLess(at, len(calls), f"no call {words} after position {at}; calls so far:\n" + "\n".join(" ".join(c) for c in calls))
            at += 1

    def start_build_env(self, n: int = 0) -> dict:
        """The environment overrides of the nth start-build call as a dict."""
        starts = [c for c in self.normalized_calls() if c[:2] == ["codebuild", "start-build"]]
        self.assertGreater(len(starts), n, "no start-build call")
        c = starts[n]
        out = {}
        for item in c[c.index("--environment-variables-override") + 1:]:
            if item.startswith("--"):
                break
            parts = dict(p.split("=", 1) for p in item.split(","))
            out[parts["name"]] = parts["value"]
        return out

    # ---- what a run leaves ---------------------------------------------------------------------------
    def receipt_path(self, account: str | None = None, region: str | None = None) -> Path:
        return self.home / ".config" / "ham" / "setup" / (account or self.ACCOUNT) / (region or self.REGION) / "direct.json"

    def receipt(self) -> dict:
        return json.loads(self.receipt_path().read_text())

    def installed(self) -> Path:
        return self.prefix / "bin" / "ham"

    def installed_admin(self) -> Path:
        """The operator tool, in the folder of the client."""
        return self.prefix / "bin" / "ham-admin"
