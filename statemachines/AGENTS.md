# statemachines

## Purpose

Amazon States Language definitions of the three Standard state machines of stage `direct`: `direct`
(the run machine `hamh-direct-run`), `direct-run-ended` (what clears a run whose execution ended early) and `direct-hold` (what holds a
run the stage starts itself). The orchestration stack reads
each file as its definition and binds its `${...}` placeholders with DefinitionSubstitutions.

## Ownership

Owned by the root contract. The orchestration stack (`infra/lib/stacks/orchestration-direct.ts`) deploys
them; `crates/run-session` answers every Task they route.

## Local Contracts

- `direct.asl.json` (stage `direct`, machine `hamh-direct-run`, `TimeoutSeconds` 2,628,000): 29 states, 15 of them Tasks and one Fail state, one loop over the sessions of a run, no
  Wait. Input `{runId}`. `Name` is the first state (`StartAt`): a Task with resource `arn:aws:states:::lambda:invoke`, function run-session, `InvocationType` `Event`, payload `{"op": "name-run", "runId.$": "$.runId"}`,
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
- `direct-run-ended.asl.json` (stage `direct`, machine `hamh-direct-run-ended`, `TimeoutSeconds` 864,000): 3 states. `Reap` is a Task that invokes `run-session` with the whole input as Payload (the EventBridge Step Functions Execution Status Change event of the run machine, status `ABORTED`, `FAILED` or `TIMED_OUT`), `ResultPath` null (the output is the input), `TimeoutSeconds` 330. Its Retry is `RunSessionInvalid` with `MaxAttempts` 0, then `States.ALL`: 300 s, `BackoffRate` 1, 1000 retries, so every other failure is retried whatever its name (a conflict during a deploy, `Sandbox.Timedout`, a permission fault). Catch `RunSessionInvalid` goes to `Dropped` (Succeed); any other failure after the last retry goes to the Fail state `ReaperGaveUp` (Error `RunNotReaped`, `CausePath` `$.failure.Cause`), so exhaustion is visible and invoking `run-ended` with the same event clears the run once the function works. The only placeholder is `RunSessionArn`. The rule `hamh-direct-run-ended` starts this machine through the role `hamh-direct-run-ended-events`, because an asynchronous `run-session` invocation from the rule would be retried twice by Lambda and then dropped. Not covered, by design of the event path: an execution whose status event never arrives, and a run whose execution was never started (a scheduled sweep of `ListExecutions` would cover the first). Structure tests: `infra/test/statemachines-direct.test.ts` and `statemachines-direct-run-ended.test.ts`; `crates/run-session/tests/machine.rs` and `reaper_machine.rs` walk both files over fakes.
- `direct.asl.json` loops over the sessions of a run. `Init` sets `loop` at session 1; `StartSession` starts session `$.loop.slice` and goes on to `HasResult`, as its catch of every error does; `HasResult` sends a session that ended with a result (`$.session.turn.runId` is present) to `NextSlice` and every other end to `Recover`; `Recover` (run-session `recover`, 150 s, no Retry, its answer and its failure dropped with `ResultPath` null, catch of everything into `NextSlice`) reads the storage of the session that left no result back into one copy, and a failure or a timeout of it is a read that was missed, never a failed run; `NextSlice` (run-session `next-slice`, 330 s, `ResultPath $.loop`, catch into `Plan`) stops the session's machine and decides; `SliceChoice` sends `loop.continue` through `ResetSession` (clears `session`, `prOut` and `prFailure`) back to `StartSession`, and anything else to `Plan`. Issue 470: `ValidationOutcome` sends a refused validation to `Repair` (run-session `plan-repair`, 330 s, catch into `Blocked`, `ResultPath $.repair`); `RepairChoice` sends `repair.repair` true through `RepairSession` (the loop state of the one repair session, `$.repair.loop`, and cleared `session`, `prOut` and `prFailure`) back to `StartSession`, and anything else to `Blocked`. The definition has 29 states, 15 of them Tasks, and `TimeoutSeconds` 2,628,000; a run's own total time (24 hours by default, at most 720) ends it long before. A run has at most 256 sessions, so one execution stays under the 25,000-event history limit. Tests: `infra/test/statemachines-direct.test.ts`; `crates/run-session/tests/slice_loop.rs` walks the real definition over fakes with a clock, and `crates/run-session/tests/b854_recovery.rs` walks the two states of the read.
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

## Work Guidance

## Verification

```bash
cd infra && ../scripts/node.sh pnpm test   # statemachines-direct.test.ts and statemachines-direct-run-ended.test.ts parse the definitions and check every route, retry and catch
scripts/cargo-slot.sh cargo nextest run -p run-session -E 'binary(=all) & test(/^machine::/)'   # walks direct.asl.json over fakes: done with a pull request, --s3-only, a new repository, a lost session, a failed validation, push, packager and a retried start
scripts/cargo-slot.sh cargo test -p run-session --test all i1145_hold::   # the hold's look: wait, start after the launch write, or a block when the named run did not deliver
```

## Child DOX Index

None.
