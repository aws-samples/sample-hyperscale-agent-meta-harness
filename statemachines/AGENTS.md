# statemachines

## Purpose

Amazon States Language definitions of the four Standard state machines of stage `direct`: `direct`
(the run machine `hamh-direct-run`), `direct-run-ended` (what clears a run whose execution ended early), `direct-hold` (what holds a
run the stage starts itself) and `prcheck` (the pull request check `hamh-direct-prcheck`, issue 1471). The stack that deploys a machine reads
its file as the definition and binds its `${...}` placeholders with DefinitionSubstitutions.

## Ownership

Owned by the root contract. The orchestration stack (`infra/lib/stacks/orchestration-direct.ts`) deploys
the first three; `crates/run-session` answers every Task they route. The delivery stack (`infra/lib/stacks/delivery.ts`, `prCheck()`) deploys `prcheck.asl.json`;
repo-gateway (op `pr-check`, `crates/delivery/src/pr_check.rs`) answers its `Plan` and CodeBuild runs its `Check`.

## Local Contracts

- `direct.asl.json` (stage `direct`, machine `hamh-direct-run`, `TimeoutSeconds` 2,628,000): 43 states, 21 of them Tasks and one Fail state, one loop over the sessions of a run and the planning wait of issue 1395 (below), and two
  Wait states: `Pause` in that loop (issue 1402) and `PlanningWait` of the planning wait (issue 1395). Input `{runId}`. `Name` is the first state (`StartAt`): a Task with resource `arn:aws:states:::lambda:invoke`, function run-session, `InvocationType` `Event`, payload `{"op": "name-run", "runId.$": "$.runId"}`,
  `ResultPath` null, `TimeoutSeconds` 15 and next state `Prepare`. Lambda accepts the event and answers at once; the machine does not wait for the name, and `Prepare` receives the execution's starting data
  unchanged. Its Retry covers only `Lambda.ServiceException`, `Lambda.TooManyRequestsException` and `Lambda.SdkClientException`: first wait 1 s, 2 retries, backoff 2, full jitter. Its Catch uses `States.ALL`,
  `ResultPath` null and next state `Prepare`; it is the one Catch that avoids `Blocked`, `Plan`, `PrFailed` and the Fail state `RunMachineFailed`, because a label is not worth a blocked run. A run whose name is not
  written keeps its prompt-built name. The call can fail only by not being made; Lambda owns what the function does with the event (its asynchronous retries), never the machine. Then `Prepare` (run-session) -> `NeedsRepo` -> `CreateRepo` (new repository only) -> `StageRepo` (repo-gateway) -> `Init` (a Pass
  that rebuilds the state with `session: {turn: {}, failure: {}}`, `prOut: {}` and `prFailure: {}`: empty objects, never null) ->
  `StartSession` (`lambda:invoke.waitForTaskToken`, `HeartbeatSeconds` 600, `TimeoutSeconds` 28,500, result at `$.session.turn`; every error,
  including `States.HeartbeatTimeout` and `States.Timeout`, is caught into `$.session.failure` and goes to `Plan`) -> `Plan` (`plan-delivery`) ->
  `HasWork` -> `ValidateBundle` -> `ValidationOutcome` -> `ScoreRisk`
  -> `HasPr` -> `PushPullRequest` (a failure goes to `PrFailed`, not Blocked) ->
  `Package` (`States.JsonMerge` of the plan's package payload and `$.prLink`, the only intrinsic) -> `Finalize` (run-session; its payload carries `prOut`, push-pr's answer,
  from which `finalize` reads what the scan left out of the pull request, issue 1226). A delivery Lambda's `StillFlagged` is named by no Retry. Anything else that
  fails (`Name` and `ScoreRisk` excepted) lands in `Blocked` (`mark-blocked`). Placeholders: `RunSessionArn`, `RepoGatewayArn`, `BundleValidatorArn`, `PackagerArn`. Retry sets: run-session
  ops retry `RunSessionConflict`, `RunSessionUnavailable` and Lambda's three errors (2 s, 6 attempts); the delivery Lambdas retry `Unavailable` and
  Lambda's (5 s, 5 attempts, 4 for `Package`). `infra/test/statemachines-direct.test.ts` checks the structure and that every `.$` path is written on every
  path that reaches the state; `crates/run-session/tests/machine.rs` walks the file over fakes (paths: done with a pull request, `--s3-only`, a new
  repository, a lost session with and without a snapshot, a failed validation, a failed pull request push, a failed packager, a retried start, and the `Name` event: sent once per execution on a channel of its own so no call index of the kill tests moves, a dead function does not stop the run, a retried then caught error reaches `Prepare` with the input untouched).
  Every Task catches `States.ALL`; the Catch of `Blocked` writes the error to `$.blockedFailure` and goes to the Fail state `RunMachineFailed` (Error `RunSessionUnreachable`, `CausePath` `$.blockedFailure.Cause`). When run-session cannot answer even `mark-blocked` (its init failed, or it stayed unavailable through every retry), the execution fails with that cause instead of ending inside `Blocked`, and the `direct-run-ended` machine clears the run once the function answers.
- `direct.asl.json`, issue 1395 part two: the planning wait. `CreateRepo` and `StageRepo` first catch `Throttled` (repo-gateway's CodeCommit
  throttle, a Lambda error type of its own) and then `Lambda.TooManyRequestsException` (Lambda's throttle of the invoke past the state's
  Retry) into `$.throttled` and go back to `Prepare`, whose payload carries the whole state (`state.$` `$`) and `startedAt.$`
  `$$.Execution.StartTime`. run-session's `prepare` (`crates/run-session/src/planning_wait.rs`) writes the wait's reason and answers the
  pause at `$.prep.result.wait` (`pauseS`, whole seconds); `NeedsRepo` checks `$.prep.result.wait` first and sends it to the Wait state
  `PlanningWait` (`SecondsPath` `$.prep.result.wait.pauseS`, next `Prepare`), which sleeps it: a pause is never slept inside a Lambda
  call, so a waiting run holds no Lambda concurrency. `Prepare` then builds the payloads again and `NeedsRepo` routes the try. `Prepare`
  catches `Lambda.TooManyRequestsException` into `$.prepThrottled` and goes to the Pass state `PlanningPause` (`Result` `{pauseS: 120,
  unreachable: true}` at `$.prep.result.wait`, the stage's pause, next `PlanningLeft`). No function runs in that loop, so the machine
  ends it, with no count of tries: every answer of `prepare` (the payloads before any throttle, every decision, and every `prepare` after a
  wait) writes `$.prep.result.waitLimit` (`deadline`, ISO 8601 UTC, and `eventsLeft`, the history events left in the wait's budget). The Choice `PlanningLeft` goes to `Blocked` when `$$.State.EnteredTime` is
  at or past `waitLimit.deadline` (`TimestampGreaterThanEqualsPath`) or `waitLimit.eventsLeft` is below one loop's 31 events
  (`NumericLessThan`), each rule an `And` that starts with `IsPresent`; with a `waitLimit` it goes on through the Pass `PlanningCount`
  (`States.MathAdd` of -31 on `eventsLeft`, the deadline kept, next `PlanningWait`), and without one (a Lambda throttle of the very first
  `Prepare`, before any answer: the one window left, whose loop of 29 events fills the history after 861 loops of at least 120 s) its
  Default is `PlanningWait`. `mark-blocked` names the time limit, or the 25,000 events of the execution's history. Their `Refused`/`Invalid` and
  `States.ALL` catches still go to `Blocked`, and their retry of `Unavailable` is as before. Four states are added.
  No count of tries ends the wait: only the run's deadline does, where `prepare` answers `Invalid` and the catch blocks the run. A decided
  try is at most 72 history events and a loop of a Lambda throttle 31 (every Retry attempt counted), and the history budget of one
  execution spaces the tries so the whole wait and the rest of a run stay under 25,000 events: the rest of a run counts `PauseCheck` and `Pause` on
  every pass of the session loop, which leaves the wait 14 tries (`crates/run-session/tests/d1395bfix_history_budget.rs` computes the loop
  from this definition, so a state added to it fails there until it is counted; `crates/run-session/tests/i1395b_planning_wait.rs`,
  `d1395bfix_planning_wait.rs` and `d1395bfixfix_planning_wait.rs` count them with
  the walker of `crates/run-session/tests/support/asl.rs`, which knows the Wait state, `And`, `NumericLessThan`,
  `TimestampGreaterThanEqualsPath` and `States.MathAdd`; `infra/test/statemachines-direct-planning-wait.test.ts` and
  `statemachines-direct-planning-bound.test.ts` pin the routes).
- The report after the delivery (issue 1527), behind `Finalize`: `ReportFollows` -> `Delivered` (Succeed), or, when the answer of `finalize` holds `reportFollows` (not for a run its owner discarded), `AwaitReport`
  (`waitForTaskToken`, heartbeat 600 s) -> `AddReport` -> `PackageReport` -> `ReportHasPr` -> `PostReport` -> `ReportAdded`. Every end of `AwaitReport` goes to `AddReport`, whose
  first act stops the session. The run is delivered, so no catch here leads to `Blocked`: `AddReport` and `ReportAdded` catch into `RunMachineFailed`, and the reaper stops
  the session. The output of `AddReport` replaces the whole state (no `ResultPath`), so the plan is not carried on. The attempts of these states are all that the 25,000 history
  events of the longest run leave (`REST_OF_A_RUN_EVENTS`): one more costs the planning wait a try. `StartSession` sends `reportAfter: true`, which tells run-session that this
  definition has the states. Tests: `crates/run-session/tests/i1527_report_after.rs` walks them; `infra/test/statemachines-direct.test.ts` pins their catches and attempts.
- `direct-run-ended.asl.json` (stage `direct`, machine `hamh-direct-run-ended`, `TimeoutSeconds` 864,000): 3 states. `Reap` is a Task that invokes `run-session` with the whole input as Payload (the EventBridge Step Functions Execution Status Change event of the run machine, status `ABORTED`, `FAILED` or `TIMED_OUT`), `ResultPath` null (the output is the input), `TimeoutSeconds` 330. Its Retry is `RunSessionInvalid` with `MaxAttempts` 0, then `States.ALL`: 300 s, `BackoffRate` 1, 1000 retries, so every other failure is retried whatever its name (a conflict during a deploy, `Sandbox.Timedout`, a permission fault). Catch `RunSessionInvalid` goes to `Dropped` (Succeed); any other failure after the last retry goes to the Fail state `ReaperGaveUp` (Error `RunNotReaped`, `CausePath` `$.failure.Cause`), so exhaustion is visible and invoking `run-ended` with the same event clears the run once the function works. The only placeholder is `RunSessionArn`. The rule `hamh-direct-run-ended` starts this machine through the role `hamh-direct-run-ended-events`, because an asynchronous `run-session` invocation from the rule would be retried twice by Lambda and then dropped. Not covered, by design of the event path: an execution whose status event never arrives, and a run whose execution was never started (a scheduled sweep of `ListExecutions` would cover the first). Structure tests: `infra/test/statemachines-direct.test.ts` and `statemachines-direct-run-ended.test.ts`; `crates/run-session/tests/machine.rs` and `reaper_machine.rs` walk both files over fakes.
- `direct.asl.json` loops over the sessions of a run. `Init` sets `loop` at session 1; `StartSession` starts session `$.loop.slice` and goes on to `HasResult`, as its catch of every error does; `HasResult` sends a session that ended with a result (`$.session.turn.runId` is present) to `NextSlice` and every other end to `Recover`; `Recover` (run-session `recover`, 150 s, no Retry, its answer and its failure dropped with `ResultPath` null, catch of everything into `NextSlice`) reads the storage of the session that left no result back into one copy, and a failure or a timeout of it is a read that was missed, never a failed run; `NextSlice` (run-session `next-slice`, 330 s, `ResultPath $.loop`, catch into `Plan`) stops the session's machine and decides; `SliceChoice` sends `loop.continue` with `loop.pauseS` 0 through `Pause` and `ResetSession` (clears `session`, `prOut` and `prFailure`) back to `StartSession`, any pause through `PauseCheck` and `ResetSession`, and anything else to `Plan`. `Pause` (the review of issue 1402) is the Wait state of the session loop (`PlanningWait` of the planning wait, below, is the other): `SecondsPath` `$.loop.pauseS`, which `NextSlice`'s ResultSelector copies from the answer's `pauseS` (0 for none; 30 s after the first slice in a row that never ran or could not restore the work, doubling, at most 900 s), and the pause counts against the run's time; the hold machine of issue 1145, which waits before the run machine starts, is not reused. `PauseCheck` (issue 1420, the callback pause) is a `lambda:invoke.waitForTaskToken` task: run-session `pause-wait` stores the task token and the pause id (`pauseWait` of the Run item, only while the run is `active` and no cancel is recorded) and returns, so the pause holds no Lambda; `TimeoutSecondsPath` is `$.loop.pauseS` and `ResultPath` null. Its `States.Timeout` is the normal end of the pause and, with `RunSessionCancelled` (the writer of a cancelled run, or control-api's cancel through `SendTaskFailure`), goes to `ResetSession`; the next `StartSession` reads the cancel flag. A Retry of Lambda's three own errors (2 attempts, first wait 1 s) and a second one of a store failure of `pause-wait` (`RunSessionUnavailable`, `RunSessionConflict`: 3 attempts, first wait 2 s, doubling) issue a new token each time, which the store writes over the one before; any other error goes to `Pause`, which then waits the whole pause. One pause with nothing retried costs 8 history events (6 of the task, 2 of `SliceChoice`); every retry used adds 15 (3 a try), and the run's most sessions, each with such a pause, fill 20,936 events, inside the history limit below. The pause itself, its doubling and its reset are `NextSlice`'s and do not change. Issue 470: `ValidationOutcome` sends a refused validation to `Repair` (run-session `plan-repair`, 330 s, catch into `Blocked`, `ResultPath $.repair`); `RepairChoice` sends `repair.repair` true through `RepairSession` (the loop state of the one repair session, `$.repair.loop`, and cleared `session`, `prOut` and `prFailure`) back to `StartSession`, and anything else to `Blocked`. The definition has 43 states, 21 of them Tasks, and `TimeoutSeconds` 2,628,000; a run's own total time (24 hours by default, at most 720) ends it long before. A run has at most 256 sessions, so one execution stays under the 25,000-event history limit. Tests: `infra/test/statemachines-direct.test.ts`; `crates/run-session/tests/slice_loop.rs` walks the real definition over fakes with a clock, and `crates/run-session/tests/b854_recovery.rs` walks the two states of the read.
- `direct-hold.asl.json` (stage `direct`, machine `hamh-direct-hold`; issue 1145): 6 states. Input `{runId, hold: {checks: 0}}`, which control-api
  sends on every try. `Check` (run-session op `hold-check`, `TimeoutSeconds` 330, the run ops' retry set; `RunSessionInvalid` goes to `Done`, any
  other failure to `Backoff`) keeps `{state, next, checks}` at `$.hold`; `Decide` sends `wait` to `Sleep` (`TimestampPath $.hold.next`, then
  `Check`), `start` to `Launch` and anything else to `Done` (Succeed). `Backoff` waits 120 s (`HOLD_LOOK_AGAIN_S`, control-api's `Retry-After`)
  and goes to `Check`. `Launch` (`arn:aws:states:::states:startExecution`) starts `${RunMachineArn}` with the name `$.runId` and the input
  `{runId}`; `StepFunctions.ExecutionAlreadyExistsException` (a closed execution of that name) is not retried and goes to `Done`, any other
  failure retries (2 s, 6 attempts) and then goes to `Backoff`. A clean look is 9 history events; run-session spaces the looks
  (`hold::pause_after_look_s`) so that the looks behind runs that work the run machine's whole `TimeoutSeconds` (`direct.asl.json`) fit
  in half of the 25,000 events an execution may hold, and a test reads `Check`, `Decide`, `Sleep`, `Launch` and `Done` from this file.
  Placeholders: `RunSessionArn`,
  `RunMachineArn`. `infra/test/statemachines-direct-hold.test.ts` checks the structure; `crates/run-session/tests/i1145_hold.rs` tests the op.
  The op reads the deploy lock before it answers `start`; the definition did not change for it.
  Issue 1247 part B: the op also answers `wait` while the image the stage's `live` serves cannot read the held run's stored request, until it serves one that reads it
  (`crates/run-session/tests/i1247_older_worker.rs`); the definition did not change for it.
  Issue 1205: run-session's `finalize` starts the run machine's execution of a run held with `--after` the run it delivered, with the same name and
  input as `Launch`, so `Launch` can meet an execution that run-session started (running with the same input: a success; closed: `Done`); the
  definition did not change for it (`crates/run-session/tests/i1205_wake.rs`).

- `prcheck.asl.json` (stage `direct`, machine `hamh-direct-prcheck`, issue 1471; no `TimeoutSeconds` of its own): 9 states. Input `{pr, tries: 0, pausedS: 0, budgetS, failure: null}`
  from the rule `hamh-direct-prcheck`'s input transformer (`budgetS` is the number of `HAMH_PR_CHECK_THROTTLE_WAIT_S`, never a substitution). `Plan` (`lambda:invoke`,
  repo-gateway, payload `{operation: pr-check, pr, tries, pausedS, budgetS, failure}`, `ResultSelector` from `$.Payload` to `$.plan`, the delivery Lambdas' retry set:
  `Unavailable` and Lambda's three errors, 5 s, 5 attempts, backoff 2; every other error into the Fail state `PrCheckNotStarted`) -> `Carry` (a Pass that keeps
  `$.plan.tries` and `$.plan.pausedS` as `$.tries` and `$.pausedS`) -> `Route` (Choice on `$.plan.action` with `StringEquals`: `none` to the Succeed state
  `NoChecksToRun`, `start` to `Check`, `pause` to `Pause`, anything else to the Fail state `PrCheckFailed`, cause `$.plan.message`) ; `Pause` (Wait, `SecondsPath`
  `$.plan.pauseS`) -> `Check` (`codebuild:startBuild.sync`, project `${ProjectName}`, the pinned start arguments of `$.plan.start`; success to the Succeed state
  `Checked`; every error caught with `ResultPath` `$.failure` back to `Plan`). Placeholders: `RepoGatewayArn`, `ProjectName`. `MAX_PR_CHECK_TRIES` (780) is the
  loops of `Plan`, `Carry`, `Route`, `Pause` and `Check` at their worst that fit 25,000 history events after the first pass; the test
  `i1471_max_tries_fit_the_history` computes it from this file. `infra/test/i1471-prcheck-machine.test.ts` compares the deployed `DefinitionString` with the file;
  `crates/run-session/tests/i1471_prcheck_machine.rs` walks it over the real op.

## Work Guidance

## Verification

```bash
cd infra && ../scripts/node.sh pnpm test   # statemachines-direct.test.ts and statemachines-direct-run-ended.test.ts parse the definitions and check every route, retry and catch
scripts/cargo-slot.sh cargo nextest run -p run-session -E 'binary(=all) & test(/^machine::/)'   # walks direct.asl.json over fakes: done with a pull request, --s3-only, a new repository, a lost session, a failed validation, push, packager and a retried start
scripts/cargo-slot.sh cargo test -p run-session --test all i1145_hold::   # the hold's look: wait, start after the launch write, or a block when the named run did not deliver
cargo nextest run -p run-session --test all -E 'test(/i1471_/)'   # prcheck.asl.json over the op pr-check: two builds and one pause, no build without a buildspec, one build for a test failure, the bounds
```

## Child DOX Index

None.
