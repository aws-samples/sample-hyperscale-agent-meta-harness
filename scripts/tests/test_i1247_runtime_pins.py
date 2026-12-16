"""Issue 1247: what a new worker runtime version does to the pin of each running run, in words (scripts/lib/runtime_pins.py).

A run's first session pins an endpoint of the worker runtime on its Run item (`runtimeEndpoint`, `runtimeVersion`), and every later session of the run calls
that endpoint. The deploy guard refuses a new worker runtime version while a run is running; before its refusal it prints one `deploy: run <id> ...` line per
running run, worded by this module: a `v<N>` pin stays on version N, `live` takes the new version at the run's next session, `DEFAULT` takes the newest version
of its runtime, a run without a pin has no session yet, and a read that failed leaves the pin unknown. The module makes no AWS call and starts no process.

Run it from the repository root:
  python3 -m pytest -q scripts/tests/test_i1247_runtime_pins.py
"""

from __future__ import annotations

import ast
import sys
import unittest
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import runtime_pins  # noqa: E402

RUN = "01K5RUNA"
KEPT = "run 01K5RUNA is pinned to v57 (version 57): it stays on version 57, and the deploy keeps v57 while the run runs"


class PinLineCase(unittest.TestCase):
    def test_i1247_a_version_endpoint_stays_on_its_version_and_the_deploy_keeps_it(self) -> None:
        self.assertEqual(runtime_pins.pin_line(RUN, "v57", "57"), KEPT)

    def test_i1247_a_version_endpoint_without_a_recorded_version_is_read_from_its_name(self) -> None:
        self.assertEqual(runtime_pins.pin_line(RUN, "v57", None), KEPT)

    def test_i1247_live_takes_the_new_version_at_the_next_session(self) -> None:
        self.assertEqual(runtime_pins.pin_line(RUN, "live", "56"),
                         "run 01K5RUNA is pinned to live (version 56 at its first session): it takes the new version at its next session")
        self.assertEqual(runtime_pins.pin_line(RUN, "live", None),
                         "run 01K5RUNA is pinned to live: it takes the new version at its next session")

    def test_i1247_default_takes_the_newest_version_of_its_runtime(self) -> None:
        self.assertEqual(runtime_pins.pin_line(RUN, "DEFAULT", "3"),
                         "run 01K5RUNA is pinned to DEFAULT: it takes the newest version of its runtime at its next session")

    def test_i1247_no_pin_means_no_session_yet(self) -> None:
        expected = "run 01K5RUNA has no pin: it has no session yet, and its first session takes the version live serves then"
        self.assertEqual(runtime_pins.pin_line(RUN, None, None), expected)
        self.assertEqual(runtime_pins.pin_line(RUN, "", None), expected)

    def test_i1247_a_name_that_is_no_version_endpoint_is_one_the_deploy_does_not_keep(self) -> None:
        # The rule of the deploy's version endpoints: `v` and a number without a leading zero.
        for name in ("v057", "x1", "v0", "V5", "v5a"):
            with self.subTest(name=name):
                self.assertEqual(runtime_pins.pin_line(RUN, name, "5"),
                                 f"run 01K5RUNA is pinned to {name}, an endpoint the deploy does not keep: its sessions call that endpoint while it exists")


class UnreadCase(unittest.TestCase):
    def test_i1247_a_read_that_failed_gives_the_line_with_the_pin_unknown(self) -> None:
        self.assertEqual(runtime_pins.unread_line(RUN, "dynamodb get-item: An error occurred (AccessDeniedException)"),
                         "run 01K5RUNA: pin unknown (its Run item could not be read: dynamodb get-item: An error occurred (AccessDeniedException))")

    def test_i1247_the_reason_is_a_few_words_on_one_line_and_never_a_marker_line(self) -> None:
        line = runtime_pins.unread_line(RUN, "DEPLOY-FAIL guard\nDEPLOY-REFUSED reason=guard " + "x" * 400)
        self.assertNotIn("\n", line)
        self.assertNotIn("DEPLOY-FAIL", line)
        self.assertNotIn("DEPLOY-REFUSED", line)
        self.assertLessEqual(len(line), 200)
        self.assertTrue(line.startswith("run 01K5RUNA: pin unknown (its Run item could not be read: "), line)
        self.assertEqual(runtime_pins.unread_line(RUN, "   "), "run 01K5RUNA: pin unknown (its Run item could not be read: no answer)")

    def test_i1247_the_rest_of_a_long_list_is_one_line(self) -> None:
        self.assertEqual(runtime_pins.more_line(3), "3 more running run(s): their pins are not read (the guard reads the first 20)")
        self.assertEqual(runtime_pins.SHOWN, 20)


class DeniedReasonCase(unittest.TestCase):
    """Issue 1380: the read of a Run item failed with DynamoDB's KMS denial, and the line cut the reason at "KMS ke...": it named neither the key nor the
    missing grant. The line keeps the call, the error name, the operation and the denied action with its resource. The account, the role session and the
    key id are made at run time."""

    def denial(self, partition: str = "aws", region: str = "us-east-1") -> tuple[str, str]:
        account = str(uuid.uuid4().int)[:12]
        key = f"arn:{partition}:kms:{region}:{account}:key/{uuid.uuid4()}"
        session = f"arn:{partition}:sts::{account}:assumed-role/hamh-setup-runner-role/AWSCodeBuild-{uuid.uuid4()}"
        reason = ("dynamodb get-item: aws: [ERROR]: An error occurred (AccessDeniedException) when calling the GetItem operation: "
                  f"KMS key access denied error: User: {session} is not authorized to perform: kms:Decrypt on resource: {key} "
                  "because no identity-based policy allows the kms:Decrypt action (Service: AWSKMS; Status Code: 400; Error Code: AccessDeniedException; "
                  f"Request ID: {uuid.uuid4()}; Proxy: null)")
        return reason, key

    def test_i1380_a_kms_denial_keeps_the_call_the_error_the_operation_and_the_missing_permission(self) -> None:
        reason, key = self.denial()
        line = runtime_pins.unread_line(RUN, reason)
        for part in ("dynamodb get-item", "AccessDeniedException", "GetItem", "kms:Decrypt", key):
            self.assertIn(part, line)
        self.assertTrue(line.startswith("run 01K5RUNA: pin unknown (its Run item could not be read: dynamodb get-item: "), line)
        self.assertNotIn("\n", line)
        self.assertNotIn("DEPLOY-", line)
        self.assertLessEqual(len(line), 200, line)

    def test_i1380_a_denial_with_a_marker_word_or_a_line_break_stays_one_line_without_it(self) -> None:
        reason, key = self.denial()
        line = runtime_pins.unread_line(RUN, reason.replace("KMS key access", "DEPLOY-FAIL\nKMS key access"))
        self.assertIn(key, line)
        self.assertNotIn("\n", line)
        self.assertNotIn("DEPLOY-", line)
        self.assertLessEqual(len(line), 200, line)

    def test_i1380_a_key_of_a_longer_partition_and_region_is_kept_whole(self) -> None:
        partition, region = "aws-us-gov", "us-gov-west-1"
        reason, key = self.denial(partition, region)
        line = runtime_pins.unread_line(RUN, reason)
        self.assertTrue(line.endswith(f"kms:Decrypt on {key})"), line)
        # The bound runtime_pins.py states beside DENIED_CHARS: 200 characters with the 8-character run id and a key in us-east-1 of
        # partition aws, plus the growth of the partition and Region names over those.
        bound = 200 + (len(partition) - len("aws")) + (len(region) - len("us-east-1"))
        self.assertLessEqual(len(line), bound, line)

    def test_i1380_a_quoted_resource_or_one_that_ends_the_sentence_is_the_arn_alone(self) -> None:
        reason, key = self.denial()
        for shown in (f'"{key}"', f"{key}.", f"{key})"):
            with self.subTest(shown=shown):
                line = runtime_pins.unread_line(RUN, reason.replace(f"resource: {key} ", f"resource: {shown} "))
                self.assertTrue(line.endswith(f"kms:Decrypt on {key})"), line)

    def test_i1380_a_denial_too_long_for_its_short_form_is_cut_like_any_reason(self) -> None:
        reason, key = self.denial()
        long_key = key + "/" + "x" * 200
        line = runtime_pins.unread_line(RUN, reason.replace(key, long_key))
        self.assertTrue(line.endswith("...)"), line)
        self.assertIn("An error occurred (AccessDeniedException)", line)
        self.assertLessEqual(len(line), 200, line)


class PinOfCase(unittest.TestCase):
    def test_i1247_the_two_members_of_a_get_item_answer(self) -> None:
        doc = {"Item": {"PK": {"S": "RUN#01K5RUNA"}, "runtimeEndpoint": {"S": "v1"}, "runtimeVersion": {"S": "1"}}}
        self.assertEqual(runtime_pins.pin_of(doc), ("v1", "1"))
        self.assertEqual(runtime_pins.pin_of({"Item": {"runtimeEndpoint": {"S": "live"}}}), ("live", None))
        self.assertEqual(runtime_pins.pin_of({"Item": {}}), (None, None))
        self.assertEqual(runtime_pins.pin_of({}), (None, None))
        self.assertEqual(runtime_pins.pin_of(None), (None, None))

    def test_i1247_an_answer_of_another_shape_is_a_failed_read(self) -> None:
        for doc in ([], {"Item": []}, {"Item": {"runtimeEndpoint": "v1"}}, {"Item": {"runtimeEndpoint": {"S": 1}}}):
            with self.subTest(doc=doc):
                with self.assertRaises(ValueError):
                    runtime_pins.pin_of(doc)


class PureCase(unittest.TestCase):
    def test_i1247_the_module_is_standard_library_only_and_calls_nothing_outside(self) -> None:
        tree = ast.parse((ROOT / "scripts" / "lib" / "runtime_pins.py").read_text(encoding="utf-8"))
        imported = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                imported.update(a.name.split(".")[0] for a in node.names)
            elif isinstance(node, ast.ImportFrom):
                imported.add((node.module or "").split(".")[0])
        self.assertLessEqual(imported, {"__future__", "re"}, imported)
        self.assertEqual(runtime_pins.VERSION_ENDPOINT.pattern, r"v([1-9][0-9]*)")


if __name__ == "__main__":
    unittest.main()
