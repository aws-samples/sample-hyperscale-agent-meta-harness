"""Issue 1525: the Python tools under scripts/lib repeat a throttled AWS CLI call by one rule (`aws_target.tried`), whatever words the service throttles in,
and say which service asked to slow down when the tries are spent. The image build repeats its registry
pull by the one helper of images/tools/fetch.sh. A stand-in aws under TMPDIR answers; no AWS call. Python standard library only.
"""

from __future__ import annotations

import os
import re
import subprocess  # nosec B404: starts the script under test with argument lists, never through a shell
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

LIB = Path(__file__).resolve().parents[1] / "lib"
sys.path.insert(0, str(LIB))
import aws_target  # noqa: E402
import deploy  # noqa: E402
import gomod_store  # noqa: E402
import teardown  # noqa: E402
import toolchain_store  # noqa: E402

THROTTLED = "An error occurred (TooManyRequestsException) when calling the PutObject operation: Too Many Requests"
REFUSED = "An error occurred (AccessDenied) when calling the PutObject operation: no"
THROUGHPUT = "An error occurred (ProvisionedThroughputExceededException) when calling the GetItem operation: The level of configured provisioned throughput was exceeded"


class AwsTriesCase(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory(prefix="aws-tries-")
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.pauses: list = []

    def stub(self, fails: int, words: str):
        """A CLI that fails `fails` times with `words`, and the file that counts its calls."""
        count = self.dir / "count"
        count.write_text("")
        stub = self.dir / "aws"
        stub.write_text(f"#!/bin/sh\nprintf x >>'{count}'\nif [ $(wc -c <'{count}') -le {fails} ]; then echo '{words}' >&2; exit 254; fi\necho '{{}}'\n")
        os.chmod(stub, 0o700)  # nosec B103: a stand-in program in the test's own folder, for its owner alone  # nosemgrep: insecure-file-permissions -- mode 0o700 gives the owner alone access to a stand-in program of this test
        return str(stub), count

    def call(self, module, fails: int, words: str):
        """The answer of `module`'s AWS wrapper over the CLI of `stub`, and the count of the calls."""
        stub, count = self.stub(fails, words)
        aws = module.Aws(stub, "us-east-1", "p", sleep=self.pauses.append)
        return aws.call(["s3api", "put-object"]), len(count.read_text())

    def test_i1525_the_teardown_asks_again_after_a_throttle_and_names_the_service(self) -> None:
        for fails, want in ((2, (True, 3)), (99, (False, 5))):
            with self.subTest(fails=fails):
                stub, count = self.stub(fails, THROTTLED)
                with mock.patch.dict(os.environ, {"TEARDOWN_AWS_BIN": stub}), mock.patch.object(teardown.time, "sleep", self.pauses.append):
                    ok, _out, err = teardown.Teardown("direct", e2e_only=False, dry_run=True).call(["ssm", "delete-parameter"])
                self.assertEqual((ok, len(count.read_text())), want, err)
        self.assertTrue(err.endswith("Parameter Store asked to slow down (too many requests at once); wait a minute, then try again"), err)

    def test_i1525_a_deploy_asks_again_for_a_throttled_read_and_sends_a_write_once(self) -> None:
        for op, calls in (("get-parameter", 5), ("put-parameter", 1)):
            with self.subTest(op=op):
                stub, count = self.stub(99, THROTTLED)
                with mock.patch.dict(os.environ, {"DEPLOY_AWS_BIN": stub}), mock.patch.object(deploy.time, "sleep", self.pauses.append):
                    with self.assertRaises(deploy.Fail) as failed:
                        deploy.Deployer("direct").aws("ssm", op)
                self.assertEqual(len(count.read_text()), calls)
                self.assertIn("Parameter Store asked to slow down (too many requests at once); wait a minute, then try again", str(failed.exception))

    def test_i1525_each_setup_call_is_started_once_keeps_its_exit_code_and_tells_a_throttle(self) -> None:
        said = "; the AWS service ssm asked to slow down (too many requests at once); wait a minute, then try again"
        for words, told in ((THROTTLED, said), (THROUGHPUT, said), (REFUSED, "")):
            with self.subTest(words=words):
                stub, count = self.stub(99, words)
                script = '. "$0/lib.sh"; REGION=r; aws_run ssm get-parameter; echo "$? $AWS_ERR"'
                env = {"PATH": os.environ["PATH"], "AWS_CLI_PROG": stub}
                cmd = ["bash", "-c", script, str(LIB.parent / "setup")]
                p = subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=120)  # nosec B603: argument list, no shell, the repository script under test  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here from a repository script and fixed words, no shell string
                self.assertEqual((len(count.read_text()), p.stdout.strip()), (1, "254 " + words + told), p.stderr)

    def test_i1525_the_code_of_the_table_is_a_throttle_and_a_setting_that_holds_the_word_is_none(self) -> None:
        named = "An error occurred (AccessDenied) when calling the GetParameter operation: no access to HAMH_DELIVERY_THROTTLE_WAIT_S"
        for words, tries in ((THROUGHPUT, 5), (named, 1)):
            with self.subTest(words=words):
                asked: list = []
                _rc, _out, err = aws_target.tried(lambda: asked.append(1) or (254, "", words), "dynamodb", self.pauses.append)
                self.assertEqual((len(asked), "; DynamoDB asked to slow down" in err), (tries, tries == 5), err)

    def test_i1525_each_wording_of_a_throttle_is_tried_again(self) -> None:
        for module in (gomod_store, toolchain_store):
            with self.subTest(module=module.__name__):
                (rc, _out, _err), calls = self.call(module, 2, THROTTLED)
                self.assertEqual((rc, calls), (0, 3))

    def test_i1525_a_throttle_that_lasts_names_the_service_and_what_to_do(self) -> None:
        (rc, _out, err), calls = self.call(gomod_store, 99, THROTTLED)
        self.assertEqual((rc, calls), (254, 5))
        self.assertTrue(err.endswith("S3 asked to slow down (too many requests at once); wait a minute, then try again"), err)
        self.assertIn("TooManyRequestsException", err)

    def test_i1525_a_refusal_is_asked_once_and_keeps_its_words(self) -> None:
        (rc, _out, err), calls = self.call(gomod_store, 99, REFUSED)
        self.assertEqual((rc, err.strip(), calls), (254, REFUSED, 1))
        self.assertEqual(self.pauses, [])

    def test_i1525_a_source_file_that_crates_share_is_an_input_of_the_delivery_image(self) -> None:
        # A crate that compiles another crate's file with #[path] has no edge to that crate, so the crate closure of the image's key misses the file.
        root = LIB.parents[1]
        shared = {(f.parent / m).resolve().relative_to(root).as_posix() for f in sorted(root.glob("crates/*/src/lib.rs"))
                  for m in re.findall(r'#\[path = "(\.\./\.\./[^"]+)"\]', f.read_text(encoding="utf-8"))}
        self.assertLessEqual(shared, set(deploy.DELIVERY_IMAGE_PATHS), "a change of the file alone must build a new delivery image")

    def test_i1525_the_image_build_repeats_its_registry_pull(self) -> None:
        script = (LIB.parents[1] / "images" / "worker-python" / "containers-assets.sh").read_text(encoding="utf-8")
        pulls = [line.strip() for line in script.splitlines() if "docker pull --" in line]
        self.assertEqual(len(pulls), 1, pulls)
        self.assertTrue(pulls[0].startswith("retry_run "), pulls[0])

    def test_i1525_the_broker_install_repeats_its_package_install(self) -> None:
        script = (LIB.parents[1] / "images" / "worker-python" / "install-broker.sh").read_text(encoding="utf-8")
        installs = [line for line in script.splitlines() if "dnf install" in line and not line.startswith("#")]
        self.assertTrue(installs and all(line.startswith("retry_run ") for line in installs), installs)

    def test_i1525_setups_one_rule_names_the_service_when_a_throttle_lasts(self) -> None:
        calls = self.dir / "calls"
        stub = self.dir / "aws"
        stub.write_text(f"#!/bin/sh\necho x >>'{calls}'\necho '{THROTTLED}' >&2\nexit 254\n")
        os.chmod(stub, 0o700)  # nosec B103: a stand-in program in the test's own folder, for its owner alone  # nosemgrep: insecure-file-permissions -- mode 0o700 gives the owner alone access to a stand-in program of this test
        env = {"PATH": os.environ["PATH"], "TMPDIR": str(self.dir), "AWS_CLI_PROG": str(stub), "HAMH_SETUP_RETRY_SECONDS": "0"}
        cmd = ["bash", str(LIB.parent / "setup" / "empty-bucket.sh"), "hamh-setup-123456789012-us-east-1"]
        p = subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=120)  # nosec B603: argument list, no shell, the repository script under test  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here from a repository script and fixed words, no shell string
        self.assertEqual((p.returncode, len(calls.read_text().split())), (1, 5), p.stdout + p.stderr)
        self.assertIn("asked to slow down (too many requests at once); wait a minute, then try again", p.stdout)

    def test_i1525_the_hint_of_the_runner_is_for_a_quota_and_a_throttle_is_told_once_in_the_error(self) -> None:
        script = '. "$0/lib.sh"; . "$0/runner.sh"; w=$1; awsx() { echo "$w" >&2; return 254; }; aws_run codebuild start-build; echo "$AWS_ERR"; rn_aws_hint'
        for code, want in (("ThrottlingException", "the AWS service codebuild asked to slow down"), ("LimitExceededException", "A quota of the account")):
            with self.subTest(code=code):
                error = f"An error occurred ({code}) when calling the StartBuild operation: no"
                cmd = ["bash", "-c", script, str(LIB.parent / "setup"), error]
                p = subprocess.run(cmd, capture_output=True, text=True, timeout=120)  # nosec B603: argument list, no shell, the repository script under test  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here from a repository script and fixed words, no shell string
                self.assertEqual(p.stdout.count(want), 1, p.stdout + p.stderr)
                self.assertEqual("asked to slow down" in p.stdout, code == "ThrottlingException", p.stdout)


if __name__ == "__main__":
    unittest.main()
