"""Issue 1429: the outputs phase of scripts/setup/runner-build.sh read /hamh/<stage>/deployment-digest once, and a 5.74 update with a few hundred active runs
ended there with exit 5 when Parameter Store throttled that read ("phase 9: outputs failed"). These cases hold the read to its tries: a throttled read
(ThrottlingException, "Rate exceeded", an HTTP 5xx) is tried again after a full-jitter pause from up to 2 s doubling to up to 60 s, no try starts 15 minutes or
later after the first, each throttled try prints one line, and a read that is still throttled at the end fails with the AWS text and the sentences that
say the deploy has finished and the stage runs the new release, that running ./setup.sh --update again finishes the update, and that name the Parameter
Store high-throughput setting. Any other failure fails after one call, as before. The reads of the skip check (`live_param`) go through the same
function, but end their tries within 60 s of the first (a read that fails there costs one deploy, as before issue 1429). A client-only update whose skip
reads were throttled, while nothing else it read says the stage differs, refuses with reason=throttled wait=yes (exit 7 in the wizard) and never names
--force-deploy: a deploy would meet the same throttle under the load that caused it. When the account says the stage differs too, the refusal stays
not-deployed and names the stage's tree as unknown (throttled), not none.

They run the script in the rig of `test_setup_runner_build.py` with two stand-ins in front of its fake `aws`: an `aws` that answers the GetParameter of named
parameters with an error text a given number of times before it hands the call on, and a `sleep` that records its argument and returns at once, so no case
waits. The script counts the pauses it asked for toward the 15 minutes, so the bound holds with the stand-in too.
"""

from __future__ import annotations

import json
import sys
import unittest
from typing import Dict, List

import test_setup_full_units as units
import test_setup_runner_build as rb

HIGH_THROUGHPUT = "/ssm/parameter-store/high-throughput-enabled"
DIGEST = "/hamh/direct/deployment-digest"
BOUND_S = 15 * 60
THROTTLE_TEXT = ("aws: [ERROR]: An error occurred (ThrottlingException) when calling the GetParameter operation (reached max retries: 2): Rate exceeded. "
                 "Ensure you have the high-throughput setting enabled for higher limits")
SERVER_TEXT = "aws: [ERROR]: An error occurred (InternalServerError) when calling the GetParameter operation (reached max retries: 2): (500)"
DENIED_TEXT = ("aws: [ERROR]: An error occurred (AccessDeniedException) when calling the GetParameter operation: User is not authorized to perform: "
               "ssm:GetParameter")

# The `aws` in front of the rig's fake: FAKE_FRONT names a JSON file {parameter name: [the error texts to answer, in order]}; each answer is used once,
# then the call goes to the fake behind it. Every GetParameter it sees is logged in FAKE_FRONT_LOG.
FRONT_AWS = r'''#!__PY__
import json, os, sys
args = sys.argv[1:]
plan_file = os.environ["FAKE_FRONT"]
if args[:2] == ["ssm", "get-parameter"] and "--name" in args:
    name = args[args.index("--name") + 1]
    with open(os.environ["FAKE_FRONT_LOG"], "a") as f:
        f.write(name + "\n")
    plan = json.load(open(plan_file))
    answers = plan.get(name) or []
    if answers:
        text = answers.pop(0)
        plan[name] = answers
        json.dump(plan, open(plan_file, "w"))
        sys.stderr.write("\n" + text + "\n")
        sys.exit(254)
os.execv(__INNER__, [__INNER__] + args)
'''

# The `sleep` stand-in: records its argument and returns at once.
SLEEP = r'''#!__PY__
import os, sys
with open(os.environ["FAKE_SLEEP_LOG"], "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\n")
'''


def ceiling_s(failed: int) -> float:
    """The highest pause after `failed` throttled tries: 2 s doubling, at most 60 s."""
    return min(2.0 * (2 ** (failed - 1)), 60.0)


class Front:
    """The two stand-ins of one rig."""

    def __init__(self, rig: rb.Rig) -> None:
        self.rig = rig
        inner = rig.bin / "aws-behind"
        (rig.bin / "aws").rename(inner)
        front = rig.bin / "aws"
        front.write_text(FRONT_AWS.replace("__PY__", sys.executable).replace("__INNER__", json.dumps(str(inner))))
        front.chmod(0o755)
        sleep = rig.bin / "sleep"
        sleep.write_text(SLEEP.replace("__PY__", sys.executable))
        sleep.chmod(0o755)
        self.plan_file = rig.tmp / "front.json"
        self.log = rig.tmp / "front.log"
        self.sleeps_file = rig.tmp / "sleeps.log"
        self.plan_file.write_text("{}")
        rig.env_extra.update({"FAKE_FRONT": str(self.plan_file), "FAKE_FRONT_LOG": str(self.log), "FAKE_SLEEP_LOG": str(self.sleeps_file)})

    def answer(self, name: str, texts: List[str]) -> None:
        plan: Dict[str, List[str]] = json.loads(self.plan_file.read_text())
        plan[name] = list(texts)
        self.plan_file.write_text(json.dumps(plan))

    def reads(self, name: str) -> int:
        if not self.log.is_file():
            return 0
        return self.log.read_text().splitlines().count(name)

    def sleeps(self) -> List[float]:
        if not self.sleeps_file.is_file():
            return []
        return [float(line.split()[0]) for line in self.sleeps_file.read_text().splitlines() if line.strip()]


def throttle_lines(proc) -> List[str]:
    """The lines of the throttled tries (never the final SETUP-FAIL line)."""
    return [line for line in (proc.stdout + proc.stderr).splitlines() if "throttled on try" in line and not line.startswith("SETUP-")]


class OutputsThrottleCase(rb.Base):
    def test_i1429_a_digest_read_throttled_twice_passes_on_the_third_try_after_two_pauses(self) -> None:
        rig = self.rig()
        front = Front(rig)
        front.answer(DIGEST, [THROTTLE_TEXT, THROTTLE_TEXT])
        proc = rig.run()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(rb.last_line(proc), "SETUP-PASS stage=direct digest=%s endpoint=%s" % (rb.DEPLOY_DIGEST[:12], rb.ENDPOINT))
        self.assertEqual(front.reads(DIGEST), 3)
        pauses = front.sleeps()
        self.assertEqual(len(pauses), 2, pauses)
        for n, pause in enumerate(pauses, start=1):
            self.assertGreaterEqual(pause, 0.0)
            self.assertLessEqual(pause, ceiling_s(n), pauses)
        lines = throttle_lines(proc)
        self.assertEqual(len(lines), 2, proc.stdout + proc.stderr)
        self.assertTrue(all(DIGEST in line for line in lines), lines)
        self.assertTrue(all("Rate exceeded" not in line for line in lines), "a try's line names the parameter and the try, not the text AWS sent")

    def test_i1429_an_http_5xx_of_the_digest_read_is_tried_again_too(self) -> None:
        rig = self.rig()
        front = Front(rig)
        front.answer(DIGEST, [SERVER_TEXT])
        proc = rig.run()
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(front.reads(DIGEST), 2)
        self.assertEqual(len(front.sleeps()), 1)
        self.assertEqual(throttle_lines(proc), [], "a fault of the service is no throttle and its line does not say so")
        faults = [line for line in (proc.stdout + proc.stderr).splitlines() if "service fault on try 1" in line]
        self.assertEqual(len(faults), 1, proc.stdout + proc.stderr)
        self.assertIn(DIGEST, faults[0])

    def test_i1429_a_read_throttled_on_every_try_fails_with_the_aws_text_and_names_the_high_throughput_setting(self) -> None:
        rig = self.rig()
        front = Front(rig)
        front.answer(DIGEST, [THROTTLE_TEXT] * 400)
        proc = rig.run()
        line = self.assertFails(proc, rig, "outputs", "cannot read %s" % DIGEST)["line"]
        self.assertIn("Rate exceeded", line, "the AWS text stays")
        self.assertIn(HIGH_THROUGHPUT, line)
        self.assertIn("throttled", line.split("Rate exceeded", 1)[1], "the added sentence says the read was throttled")
        pauses = front.sleeps()
        tries = front.reads(DIGEST)
        self.assertGreater(tries, 2)
        self.assertEqual(len(pauses), tries - 1, "one pause before each try after the first")
        for n, pause in enumerate(pauses, start=1):
            self.assertLessEqual(pause, ceiling_s(n), pauses)
        self.assertLess(sum(pauses), BOUND_S, "no try starts 15 minutes or later after the first")
        self.assertGreater(sum(pauses), BOUND_S - 2 * 60, "the tries go on until the next pause could reach the bound")
        self.assertEqual(len(throttle_lines(proc)), tries, "one line for each throttled try")
        phase = {ln["name"]: ln for ln in rig.phase_lines()}["outputs"]
        self.assertEqual(phase["state"], "failed")
        self.assertIn(HIGH_THROUGHPUT, phase["detail"], "the record of the phase keeps the sentence too")

    def test_i1429_a_service_fault_on_every_try_fails_with_the_aws_text_and_no_throttle_sentence(self) -> None:
        rig = self.rig()
        front = Front(rig)
        front.answer(DIGEST, [SERVER_TEXT] * 400)
        proc = rig.run()
        line = self.assertFails(proc, rig, "outputs", "cannot read %s" % DIGEST)["line"]
        self.assertIn("InternalServerError", line)
        self.assertNotIn(HIGH_THROUGHPUT, line, "the setting is named only after a throttle")
        out = (proc.stdout + proc.stderr).splitlines()
        self.assertEqual(throttle_lines(proc), [], "no line says throttled")
        last = [ln for ln in out if "service fault on try" in ln and "no try is left" in ln]
        self.assertEqual(len(last), 1, "the last try's line names the fault")
        self.assertEqual(front.reads(DIGEST), len(front.sleeps()) + 1)

    def test_i1429_a_failure_that_is_no_throttle_fails_after_one_call_with_no_pause(self) -> None:
        rig = self.rig()
        front = Front(rig)
        front.answer(DIGEST, [DENIED_TEXT])
        proc = rig.run()
        line = self.assertFails(proc, rig, "outputs", "cannot read %s" % DIGEST)["line"]
        self.assertIn("AccessDeniedException", line)
        self.assertNotIn(HIGH_THROUGHPUT, line)
        self.assertEqual(front.reads(DIGEST), 1)
        self.assertEqual(front.sleeps(), [])
        self.assertEqual(throttle_lines(proc), [])


class SkipReadsCase(rb.Base):
    def passed_once(self) -> rb.Rig:
        """A first build that passed and left its tree and account file in SSM (`RerunCase.passed_once` of the rig's suite)."""
        return rb.RerunCase.passed_once(self)  # type: ignore[arg-type]

    def second(self, rig: rb.Rig):
        return rb.RerunCase.second(self, rig)  # type: ignore[arg-type]

    def test_i1429_a_throttled_read_of_the_skip_check_is_tried_again_and_the_deploy_is_still_skipped(self) -> None:
        rig = self.passed_once()
        front = Front(rig)
        front.answer("/hamh/direct/deployed-source-tree", [THROTTLE_TEXT])
        proc = self.second(rig)
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(rig.calls("deploy"), [], "the deploy is skipped: the account said the same on the second try")
        self.assertEqual(front.reads("/hamh/direct/deployed-source-tree"), 2)
        self.assertEqual(len(front.sleeps()), 1)


# The review of the first run of issue 1429. A read of the skip check that is still throttled costs one deploy, so its tries end within
# SKIP_BOUND_S of the first (the backoff's own ceiling); the outputs read keeps its 15 minutes, and its last words say the stage runs the new release.
SKIP_BOUND_S = 60
TREE = "/hamh/direct/deployed-source-tree"
FINISHED = "the deploy has finished and the stage runs the new release"
AGAIN = "running ./setup.sh --update again finishes the update once the throttling has eased, or after the high-throughput setting is on"


class D1429FixCase(rb.Base):
    def assertGaveUpWithinTheSkipBound(self, proc, front: Front) -> None:
        pauses = front.sleeps()
        self.assertEqual(front.reads(TREE), len(pauses) + 1, "one pause before each try after the first")
        self.assertGreaterEqual(front.reads(TREE), 5, "pauses of up to 2, 4, 8 and 16 s end before 60 s, so at least five tries are made")
        for n, pause in enumerate(pauses, start=1):
            self.assertLessEqual(pause, ceiling_s(n), pauses)
        self.assertLess(sum(pauses), SKIP_BOUND_S, "no try of the skip check starts 60 s or later after the first")
        out = (proc.stdout + proc.stderr).splitlines()
        last = [ln for ln in out if TREE in ln and "no try is left within %d s of the first" % SKIP_BOUND_S in ln]
        self.assertEqual(len(last), 1, proc.stdout + proc.stderr)

    def test_d1429fix_a_read_still_throttled_at_the_bound_says_the_deploy_finished_and_how_to_finish(self) -> None:
        rig = self.rig()
        front = Front(rig)
        front.answer(DIGEST, [THROTTLE_TEXT] * 400)
        proc = rig.run()
        line = self.assertFails(proc, rig, "outputs", "cannot read %s" % DIGEST)["line"]
        self.assertIn("Rate exceeded", line, "the AWS text stays")
        self.assertIn(FINISHED, line)
        self.assertIn(AGAIN, line)
        self.assertIn(HIGH_THROUGHPUT, line, "the words on the high-throughput setting stay")
        detail = {ln["name"]: ln for ln in rig.phase_lines()}["outputs"]["detail"]
        for words in (FINISHED, AGAIN, HIGH_THROUGHPUT, "throttled"):
            self.assertIn(words, detail, "the record of the phase, which setup shows, keeps the whole sentence")
        self.assertEqual(rig.result()["detail"], detail)

    def test_d1429fix_a_long_aws_line_is_cut_so_the_sentences_stay_whole_in_the_record(self) -> None:
        rig = self.rig()
        front = Front(rig)
        long_text = THROTTLE_TEXT + " " + "detail " * 60
        front.answer(DIGEST, [long_text] * 400)
        line = self.assertFails(rig.run(), rig, "outputs", "cannot read %s" % DIGEST)["line"]
        detail = {ln["name"]: ln for ln in rig.phase_lines()}["outputs"]["detail"]
        self.assertLessEqual(len(line) - len("SETUP-FAIL outputs "), 500, "the detail fits what the record keeps")
        self.assertEqual(detail, line[len("SETUP-FAIL outputs "):], "the record kept the detail as it was printed, nothing cut off its end")
        self.assertTrue(detail.endswith("raises its limits and is charged"), detail[-80:])
        for words in (FINISHED, AGAIN, HIGH_THROUGHPUT):
            self.assertIn(words, detail)
        self.assertIn("...", detail.split(". Still throttled", 1)[0], "the AWS line is the part that is cut")

    def test_d1429fix_the_deploy_finished_words_follow_a_throttle_only(self) -> None:
        rig = self.rig()
        front = Front(rig)
        front.answer(DIGEST, [DENIED_TEXT])
        line = self.assertFails(rig.run(), rig, "outputs", "cannot read %s" % DIGEST)["line"]
        self.assertNotIn(FINISHED, line)
        self.assertIn("AccessDeniedException", line)

    def test_d1429fix_a_lasting_throttle_of_the_skip_check_gives_up_within_60_s_and_the_update_deploys(self) -> None:
        rig = rb.RerunCase.passed_once(self)  # type: ignore[arg-type]
        front = Front(rig)
        front.answer(TREE, [THROTTLE_TEXT] * 400)
        proc = rb.RerunCase.second(self, rig)  # type: ignore[arg-type]
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertEqual(len(rig.calls("deploy")), 1, "the skip check gave up, so the update deploys, as before issue 1429")
        self.assertGaveUpWithinTheSkipBound(proc, front)
        self.assertEqual(front.reads(DIGEST), 2, "the skip check and the outputs phase each read the digest once")

    def test_d1429fix_a_lasting_throttle_of_the_client_only_check_gives_up_within_60_s_and_refuses_as_before(self) -> None:
        rig = rb.Rig(self)
        self.assertEqual(rig.run().returncode, 0, "the first build deploys")
        rig.mark_deployed()
        front = Front(rig)
        front.answer(TREE, [THROTTLE_TEXT] * 400)
        rig.build_id = "hamh-setup-runner:99999999-2222-3333-4444-555555555556"
        proc = rig.run(CODEBUILD_BUILD_ID=rig.build_id, SETUP_CLIENT_ONLY="1")
        self.assertNotEqual(proc.returncode, 0)
        self.assertEqual(rig.result()["failedPhase"], "refused", "the account did not say it runs this tree: refused as when the read failed at once")
        self.assertGaveUpWithinTheSkipBound(proc, front)

    def test_d1429fix_the_detail_bound_of_the_script_is_the_one_runner_state_cuts_at(self) -> None:
        text = rb.sup.BUILD_SCRIPT.read_text()
        sys.path.insert(0, str(rb.sup.STATE_HELPER.parent))
        try:
            import runner_state
        finally:
            sys.path.pop(0)
        self.assertIn("\nSSM_DETAIL_MAX=%d\n" % runner_state.DETAIL_MAX, text, "the words of a throttled read are fitted to what the record keeps")
        self.assertIn("\nSSM_SKIP_BOUND_S=$SSM_MAX_PAUSE_S\n", text, "the skip check ends its tries at the backoff's own ceiling")


# The review of the second run of issue 1429. Under a lasting throttle the next try meets the same throttle, so the outputs failure says when running the
# update again finishes it, and a client-only build whose skip read gave up on a throttle says to wait or turn the setting on, never to deploy again
# (`--force-deploy` would deploy under the very load that caused the throttle).
CONFIG = "/hamh/direct/deployment-config-digest"
FORCE = "--force-deploy"


class D1429FixFixCase(rb.Base):
    def client_only(self, plan: Dict[str, List[str]]):
        rig = rb.Rig(self)
        self.assertEqual(rig.run().returncode, 0, "the first build deploys")
        rig.mark_deployed()
        front = Front(rig)
        for name, texts in plan.items():
            front.answer(name, texts)
        rig.build_id = "hamh-setup-runner:99999999-2222-3333-4444-555555555557"
        proc = rig.run(CODEBUILD_BUILD_ID=rig.build_id, SETUP_CLIENT_ONLY="1")
        self.assertNotEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        result = rig.result()
        self.assertEqual(result["failedPhase"], "refused", result)
        return proc, rig, result["detail"]

    def test_d1429fixfix_the_outputs_failure_says_when_running_the_update_again_finishes_it(self) -> None:
        rig = self.rig()
        front = Front(rig)
        front.answer(DIGEST, [THROTTLE_TEXT] * 400)
        line = self.assertFails(rig.run(), rig, "outputs", "cannot read %s" % DIGEST)["line"]
        when = "once the throttling has eased, or after the high-throughput setting is on"
        self.assertIn("running ./setup.sh --update again finishes the update " + when, line)
        self.assertIn("Rate exceeded", line, "the AWS text stays")
        detail = {ln["name"]: ln for ln in rig.phase_lines()}["outputs"]["detail"]
        self.assertIn(when, detail, "the record of the phase keeps the words too")
        self.assertIn(HIGH_THROUGHPUT, detail)

    def test_d1429fixfix_a_client_only_skip_read_that_gave_up_on_a_throttle_says_to_wait_not_to_deploy(self) -> None:
        _, _, detail = self.client_only({TREE: [THROTTLE_TEXT] * 400})
        self.assertNotIn(FORCE, detail, "a deploy under the load that caused the throttle is no way on")
        self.assertNotIn("deployed-source-tree none", detail, "the stage's tree is unknown, not none")
        self.assertIn(TREE, detail, "the refusal names the read that was throttled")
        self.assertIn("throttled", detail)
        self.assertIn("Wait", detail)
        self.assertIn(HIGH_THROUGHPUT, detail, "and the setting that raises the limits")
        self.assertTrue(detail.startswith("reason=throttled wait=yes stage=unchanged :: "), detail)
        self.assertLessEqual(len(detail), 500, "the record keeps the whole sentence")

    def test_d1429fixfix_a_throttle_of_the_config_read_alone_is_named_too(self) -> None:
        _, _, detail = self.client_only({CONFIG: [THROTTLE_TEXT] * 400})
        self.assertNotIn(FORCE, detail)
        self.assertIn(CONFIG, detail)
        self.assertNotIn(TREE, detail, "only the read that was throttled is named")
        self.assertIn(HIGH_THROUGHPUT, detail)

    def test_d1429fixfix_a_client_only_refusal_for_another_cause_keeps_its_words(self) -> None:
        _, _, detail = self.client_only({TREE: [DENIED_TEXT]})
        self.assertTrue(detail.startswith("reason=not-deployed wait=no stage=unchanged :: "), detail)
        self.assertIn("deployed-source-tree none", detail)
        self.assertIn("Run ./setup.sh --update --force-deploy to deploy it.", detail)
        self.assertNotIn(HIGH_THROUGHPUT, detail)

    def test_d1429fixfix_a_throttled_tree_read_names_the_stage_tree_unknown_when_the_account_file_differs(self) -> None:
        # The tree read gave up on a throttle and the account file differs: the refusal is not-deployed (the account says the stage
        # differs), and the stage's tree is unknown, not none.
        rig = rb.Rig(self)
        self.assertEqual(rig.run().returncode, 0, "the first build deploys")
        rig.mark_deployed()
        rig.state["ssm"][CONFIG] = "0" * 64
        front = Front(rig)
        front.answer(TREE, [THROTTLE_TEXT] * 400)
        rig.build_id = "hamh-setup-runner:99999999-2222-3333-4444-555555555560"
        rig.run(CODEBUILD_BUILD_ID=rig.build_id, SETUP_CLIENT_ONLY="1")
        detail = rig.result()["detail"]
        self.assertTrue(detail.startswith("reason=not-deployed wait=no stage=unchanged :: "), detail)
        self.assertIn("deployed-source-tree unknown (throttled)", detail)
        self.assertNotIn("deployed-source-tree none", detail, "a read that gave up on a throttle says nothing about the stage's tree")

    def test_d1429fixfix_a_throttle_does_not_hide_an_account_file_that_differs(self) -> None:
        rig = rb.Rig(self)
        self.assertEqual(rig.run().returncode, 0, "the first build deploys")
        rig.mark_deployed()
        rig.state["ssm"][CONFIG] = "0" * 64
        front = Front(rig)
        front.answer(TREE, [THROTTLE_TEXT] * 400)
        rig.build_id = "hamh-setup-runner:99999999-2222-3333-4444-555555555558"
        rig.run(CODEBUILD_BUILD_ID=rig.build_id, SETUP_CLIENT_ONLY="1")
        detail = rig.result()["detail"]
        self.assertTrue(detail.startswith("reason=not-deployed wait=no stage=unchanged :: "), "the account says the stage differs: " + detail)

    def test_d1429fixfix_a_throttle_does_not_hide_a_stack_that_is_not_complete(self) -> None:
        rig = rb.Rig(self)
        self.assertEqual(rig.run().returncode, 0, "the first build deploys")
        rig.mark_deployed()
        rig.state.setdefault("stack_statuses", {})["hamh-direct-data"] = "UPDATE_ROLLBACK_FAILED"
        front = Front(rig)
        front.answer(TREE, [THROTTLE_TEXT] * 400)
        rig.build_id = "hamh-setup-runner:99999999-2222-3333-4444-555555555559"
        rig.run(CODEBUILD_BUILD_ID=rig.build_id, SETUP_CLIENT_ONLY="1")
        detail = rig.result()["detail"]
        self.assertTrue(detail.startswith("reason=not-deployed wait=no stage=unchanged :: "), detail)
        self.assertIn("hamh-direct-data is UPDATE_ROLLBACK_FAILED", detail)


# The review of this run: the longest stage name (a letter and 10 more, scripts/lib/aws_target.py STAGE_NAME) makes the head of the outputs detail 5
# characters longer than `direct`, and the words must still leave the AWS line whole up to "Rate exceeded"; the wizard reads the throttle refusal as one
# that waiting cures.
LONG_STAGE = "qa345678901"


def long_stage_rig(case: unittest.TestCase) -> rb.Rig:
    rig = rb.Rig(case)
    rig.state["stacks"].update({"hamh-%s-%s" % (LONG_STAGE, n): {} for n in rb.STACK_NAMES})
    rig.state["stacks"]["hamh-%s-control" % LONG_STAGE] = {"V1ApiUrl": rb.ENDPOINT.replace("/direct", "/" + LONG_STAGE),
                                                           "InternalApiUrl": "https://internal.example.invalid/" + LONG_STAGE}
    rig.state["stacks"]["hamh-%s-runtimes" % LONG_STAGE] = {"WorkerPythonRuntimeId": "rt-2"}
    rig.state["ssm"]["/hamh/%s/deployment-digest" % LONG_STAGE] = rb.DEPLOY_DIGEST
    return rig


class D1429FixFixLongStageCase(rb.Base):
    def test_d1429fixfix_the_longest_stage_name_keeps_the_aws_line_up_to_rate_exceeded(self) -> None:
        self.assertRegex(LONG_STAGE, r"^[a-z][a-z0-9]{10}$")
        rig = long_stage_rig(self)
        front = Front(rig)
        front.answer("/hamh/%s/deployment-digest" % LONG_STAGE, [THROTTLE_TEXT] * 400)
        proc = rig.run(SETUP_STAGE=LONG_STAGE)
        line = self.assertFails(proc, rig, "outputs", "cannot read /hamh/%s/deployment-digest" % LONG_STAGE)["line"]
        self.assertIn("Rate exceeded", line, "the AWS text stays, also for the longest stage name")
        detail = {ln["name"]: ln for ln in rig.phase_lines()}["outputs"]["detail"]
        self.assertIn("Rate exceeded", detail)
        for words in (FINISHED, AGAIN, HIGH_THROUGHPUT):
            self.assertIn(words, detail)

    def test_d1429fixfix_both_reads_throttled_on_the_longest_stage_name_fit_the_record(self) -> None:
        rig = long_stage_rig(self)
        front = Front(rig)
        for name in ("deployed-source-tree", "deployment-config-digest"):
            front.answer("/hamh/%s/%s" % (LONG_STAGE, name), [THROTTLE_TEXT] * 400)
        proc = rig.run(SETUP_STAGE=LONG_STAGE, SETUP_CLIENT_ONLY="1")
        self.assertNotEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        detail = rig.result()["detail"]
        self.assertTrue(detail.startswith("reason=throttled wait=yes stage=unchanged :: "), detail)
        self.assertTrue(detail.endswith("then run ./setup.sh --update again."), "the record keeps the sentence to its end: " + detail)


class D1429FixFixWizardCase(units.HelperCase):
    def test_d1429fixfix_the_wizard_reads_the_throttle_refusal_as_exit_7(self) -> None:
        rig = rb.Rig(self)
        front = Front(rig)
        front.answer(TREE, [THROTTLE_TEXT] * 400)
        front.answer(CONFIG, [THROTTLE_TEXT] * 400)
        proc = rig.run(SETUP_CLIENT_ONLY="1")
        raw = rig.get("results/%s/result.json" % rb.BUILD_ID)
        self.assertIsNotNone(raw, proc.stdout + proc.stderr)
        flat = self.sh('printf "%s" "$DOC" | json_flat', "json", DOC=raw.decode())
        self.assertEqual(flat.returncode, 0, flat.stderr)
        p = self.sh('RN_ACTION=deploy; RES_FLAT=$FLAT; rn_fail_code; rn_refusal action', "lib", "json", "client", "runner", FLAT=flat.stdout.rstrip("\n"))
        self.assertEqual(p.returncode, 0, p.stderr)
        code, action = p.stdout.split("\n", 1)
        self.assertEqual(code, "7", "a refusal that waiting cures is exit 7")
        self.assertTrue(action.startswith("Parameter Store still throttled the read of "), action)


if __name__ == "__main__":
    unittest.main()
