import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";

// Direct run: the structure of statemachines/direct.asl.json, the run machine of stage `direct`.
// The machine is 43 states and 21 Tasks (one a Fail state); run-session decides every step and the machine only routes. After each session
// `NextSlice` asks run-session whether another follows, and the one cycle of the graph (StartSession, HasResult, Recover, NextSlice, SliceChoice,
// Pause, ResetSession) is that loop. A session that left no result passes `Recover` on its way to `NextSlice`. Issue 1402: the Wait state
// `Pause` waits the seconds NextSlice wrote before the next session (0 for none). Issue 1420: a pause passes `PauseCheck`, a callback task that
// waits it holding no Lambda and that a cancel ends at once, and goes on to `ResetSession`; `Pause` waits the whole pause when `PauseCheck` failed.
// The behavior of the paths is tested in crates/run-session/tests/machine.rs and slice_loop.rs, which walk this same file over fakes of its four Lambdas.
const ASL = new URL("../../statemachines/direct.asl.json", import.meta.url);
const text = readFileSync(ASL, "utf8");
const def = JSON.parse(text) as { StartAt: string; TimeoutSeconds?: number; States: Record<string, any> };
const states = def.States;
const names = Object.keys(states);

/** Every state a state names: Next, Default, each Choice's Next, each Catch's Next. */
function targets(st: any): string[] {
  return [
    ...(st.Next ? [st.Next] : []),
    ...(st.Default ? [st.Default] : []),
    ...(st.Choices ?? []).map((c: any) => c.Next),
    ...(st.Catch ?? []).map((c: any) => c.Next),
  ];
}

describe("direct.asl.json: shape", () => {
  test("43 states, 21 of them Tasks, and the machine has a timeout of the longest total a run may ask for plus the delivery", () => {
    // Issue 1395 part two: PlanningLeft and PlanningCount end the loop of a Lambda throttle of Prepare in the machine.
    // Issue 1527: the eight states behind Finalize wait for a report that follows the delivery and add it.
    expect(names.length).toBe(43);
    expect(names.filter((n) => states[n].Type === "Task").length).toBe(21);
    expect(def.StartAt).toBe("Name");
    // 30 days (MAX_MAX_RUN_S) and ten hours for the stage preparation and the delivery
    expect(def.TimeoutSeconds).toBe(30 * 24 * 3600 + 36_000);
  });

  test("every Next, Default and Catch target names a state, and every state is reachable from the first one", () => {
    for (const n of names) for (const t of targets(states[n])) expect(names, `${n} -> ${t}`).toContain(t);
    expect(names).toContain(def.StartAt);
    const seen = new Set<string>();
    const walk = (n: string) => {
      if (seen.has(n)) return;
      seen.add(n);
      targets(states[n]).forEach(walk);
    };
    walk(def.StartAt);
    expect([...seen].sort()).toEqual([...names].sort());
  });

  test("the only cycles are the slice loop, the one repair session and (issue 1395) the planning wait, and the two Wait states are the pause of that loop and the planning wait's: a lost session is the heartbeat's to find, not a poll loop", () => {
    // Issue 1395 part two: the run machine, not a Lambda call, sleeps the pause of the planning wait, in `PlanningWait`. Issue 1402: the
    // other Wait state is `Pause`, between SliceChoice and ResetSession, and it waits what NextSlice wrote.
    expect(names.filter((n) => states[n].Type === "Wait")).toEqual(["PlanningWait", "Pause"]);
    const color = new Map<string, number>();
    const visit = (n: string) => {
      if (color.get(n) === 1) throw new Error(`cycle through ${n}`);
      if (color.get(n) === 2) return;
      color.set(n, 1);
      // the edges that close a loop: ResetSession back to StartSession, RepairSession back to StartSession, (issue 1420)
      // PauseCheck back to SliceChoice, the steps of a long pause in the definition before the review of the fix of issue 1402 (the callback task
      // goes on to ResetSession, so the edge no longer exists and the filter passes everything), and (issue 1395) the Throttled catch of
      // CreateRepo and StageRepo back to Prepare, whose op answers the pause, and the Wait state PlanningWait back to Prepare
      const closesALoop = (t: string) =>
        ((n === "ResetSession" || n === "RepairSession") && t === "StartSession") ||
        (n === "PauseCheck" && t === "SliceChoice") ||
        ((n === "CreateRepo" || n === "StageRepo" || n === "PlanningWait") && t === "Prepare");
      targets(states[n]).filter((t) => !closesALoop(t)).forEach(visit);
      color.set(n, 2);
    };
    expect(() => visit(def.StartAt)).not.toThrow();
    expect(states.ResetSession.Next).toBe("StartSession");
    expect(states.ResetSession.Type).toBe("Pass");
    expect(states.RepairSession.Next).toBe("StartSession");
    expect(states.RepairSession.Type).toBe("Pass");
    // Issue 1395: the planning wait is the Throttled catch and (issue 1395 part two) the catch of Lambda's throttle of the invoke; nothing else
    // of the two states goes back.
    for (const n of ["CreateRepo", "StageRepo"]) {
      expect(targets(states[n]).filter((t) => t === "Prepare"), n).toEqual(["Prepare", "Prepare"]);
      expect(states[n].Catch[0], n).toEqual({ ErrorEquals: ["Throttled"], ResultPath: "$.throttled", Next: "Prepare" });
      expect(states[n].Catch[1], n).toEqual({ ErrorEquals: ["Lambda.TooManyRequestsException"], ResultPath: "$.throttled", Next: "Prepare" });
    }
  });

  test("issue 470: a failed validation asks run-session plan-repair, whose answer starts one repair session or ends the run blocked", () => {
    expect(states.ValidationOutcome.Default).toBe("Repair");
    expect(states.Repair.Parameters.Payload).toEqual({
      op: "plan-repair", "runId.$": "$.runId", "staged.$": "$.staged.result", "validated.$": "$.validated.result", "loop.$": "$.loop",
    });
    expect(states.Repair.ResultPath).toBe("$.repair");
    expect(states.Repair.Catch).toEqual([{ ErrorEquals: ["States.ALL"], ResultPath: "$.repairFailure", Next: "Blocked" }]);
    expect(states.RepairChoice.Choices).toEqual([{ Variable: "$.repair.repair", BooleanEquals: true, Next: "RepairSession" }]);
    expect(states.RepairChoice.Default).toBe("Blocked");
    expect(states.RepairSession.Parameters["loop.$"]).toBe("$.repair.loop");
  });

  test("a state ends the execution only when it has End or no successor: Delivered, ReportAdded and Blocked, and the Fail state after a Blocked that could not run", () => {
    const ends = names.filter((n) => states[n].End === true || states[n].Type === "Succeed" || states[n].Type === "Fail");
    expect(ends.sort()).toEqual(["Blocked", "Delivered", "ReportAdded", "RunMachineFailed"]);
    for (const n of names) {
      if (ends.includes(n)) continue;
      expect(targets(states[n]).length, n).toBeGreaterThan(0);
    }
  });
});

describe("direct.asl.json: what it does not hold", () => {
  test("no state names a function of the multi-agent line", () => {
    for (const forbidden of ["RunTasksArn", "DispatchArn", "GateRunnerArn", "EvaluateArn", "HiddenAdmissionArn", "GoalStepArn", "AdmissionArn"]) {
      expect(text).not.toContain(forbidden);
    }
    expect(text).not.toContain("worker-goal-loop");
  });

  test("the only substitutions are the four functions", () => {
    const subs = [...new Set(text.match(/\$\{[A-Za-z]+\}/g) ?? [])].sort();
    expect(subs).toEqual(["${BundleValidatorArn}", "${PackagerArn}", "${RepoGatewayArn}", "${RunSessionArn}"]);
  });

  test("the only intrinsic functions are States.JsonMerge and (issue 1395 part two, the count of PlanningCount) States.MathAdd", () => {
    const used = [...new Set([...text.matchAll(/States\.([A-Za-z]+)\(/g)].map((m) => m[1]))];
    expect(used.sort()).toEqual(["JsonMerge", "MathAdd"]);
  });

  test("no word of the harness checking the work in any state's comment", () => {
    const comments = names.map((n) => states[n].Comment ?? "").join(" ") + (JSON.parse(text).Comment as string);
    for (const banned of ["verified", "tested", "gated", "evaluated"]) {
      expect(new RegExp(`\\b${banned}\\b`, "i").test(comments), banned).toBe(false);
    }
  });
});

// Issue 762 (review of run D762, finding 1): the model-scored part of the risk report runs between a passing validation and the delivery. The
// run-session op `score-risk` reads the validator's fixed report and change record, asks the utility model once and writes the record the packager
// merges. Its answer is dropped and every failure goes on to HasPr, so the step can never block or change a delivery.
describe("direct.asl.json: the ScoreRisk state", () => {
  test("d762fix_a_passing_validation_goes_to_ScoreRisk_and_ScoreRisk_goes_on_to_HasPr", () => {
    expect(states.ValidationOutcome.Choices).toEqual([{ Variable: "$.validated.result.pass", BooleanEquals: true, Next: "ScoreRisk" }]);
    expect(states.ValidationOutcome.Default).toBe("Repair");
    const s = states.ScoreRisk;
    expect(s.Type).toBe("Task");
    expect(s.Resource).toBe("arn:aws:states:::lambda:invoke");
    expect(s.Parameters).toEqual({
      FunctionName: "${RunSessionArn}",
      Payload: { op: "score-risk", "runId.$": "$.runId", "headSha.$": "$.plan.result.validate.headSha" },
    });
    expect(s.Next).toBe("HasPr");
    // Only HasPr is reached from it: no other state names ScoreRisk, and HasPr is entered from ScoreRisk alone.
    expect(names.filter((n) => targets(states[n]).includes("ScoreRisk"))).toEqual(["ValidationOutcome"]);
    expect(names.filter((n) => targets(states[n]).includes("HasPr"))).toEqual(["ScoreRisk"]);
  });

  test("d762fix_ScoreRisk_drops_its_answer_retries_Lambda_errors_and_catches_everything_into_HasPr_within_about_90_s", () => {
    const s = states.ScoreRisk;
    expect(s.ResultPath).toBeNull();
    expect(s.ResultSelector).toBeUndefined();
    expect(s.TimeoutSeconds).toBeGreaterThanOrEqual(60);
    expect(s.TimeoutSeconds).toBeLessThanOrEqual(120);
    expect(s.Retry).toEqual([expect.objectContaining({ ErrorEquals: ["Lambda.ServiceException", "Lambda.TooManyRequestsException", "Lambda.SdkClientException"] })]);
    expect(JSON.stringify(s.Retry)).not.toContain("States.ALL");
    expect(s.Catch).toEqual([{ ErrorEquals: ["States.ALL"], ResultPath: null, Next: "HasPr" }]);
  });
});

describe("direct.asl.json: the Name state", () => {
  const name = states.Name;

  test("it is the first state, asks run-session to name the run and does not wait for the answer", () => {
    expect(def.StartAt).toBe("Name");
    expect(name.Type).toBe("Task");
    expect(name.Resource).toBe("arn:aws:states:::lambda:invoke");
    expect(name.Parameters).toEqual({ FunctionName: "${RunSessionArn}", InvocationType: "Event", Payload: { op: "name-run", "runId.$": "$.runId" } });
    expect(name.Next).toBe("Prepare");
  });

  test("its result is dropped, so Prepare gets the input of the execution", () => {
    expect(name.ResultPath).toBeNull();
    expect(name.ResultSelector).toBeUndefined();
    expect(name.Catch).toEqual([{ ErrorEquals: ["States.ALL"], ResultPath: null, Next: "Prepare" }]);
  });

  test("a call that cannot be made is tried three times in all, with a short wait, and then ignored: a label never blocks a run", () => {
    expect(name.TimeoutSeconds).toBe(15);
    expect(name.Retry).toEqual([
      {
        ErrorEquals: ["Lambda.ServiceException", "Lambda.TooManyRequestsException", "Lambda.SdkClientException"],
        IntervalSeconds: 1,
        MaxAttempts: 2,
        BackoffRate: 2,
        JitterStrategy: "FULL",
      },
    ]);
    expect(JSON.stringify(name.Retry)).not.toContain("RunSession");
  });

  test("no other state sends an asynchronous call: every other Task waits for its Lambda's answer", () => {
    const events = names.filter((n) => states[n].Parameters?.InvocationType !== undefined);
    expect(events).toEqual(["Name"]);
  });
});

describe("direct.asl.json: the session state", () => {
  const start = states.StartSession;
  test("waits for the task token with a heartbeat of 600 s and a timeout of 28,500 s", () => {
    expect(start.Resource).toBe("arn:aws:states:::lambda:invoke.waitForTaskToken");
    expect(start.HeartbeatSeconds).toBe(600);
    expect(start.TimeoutSeconds).toBe(28_500);
    expect(start.TimeoutSeconds).toBeGreaterThan(start.HeartbeatSeconds);
    expect(start.ResultPath).toBe("$.session.turn");
    expect(start.Parameters.Payload["taskToken.$"]).toBe("$$.Task.Token");
    expect(start.Parameters.Payload.op).toBe("start-session");
  });

  test("a lost session, a timeout and every other failure go on to HasResult with the failure kept", () => {
    expect(start.Catch).toEqual([{ ErrorEquals: ["States.ALL"], ResultPath: "$.session.failure", Next: "HasResult" }]);
    expect(start.Next).toBe("HasResult");
  });

  test("a session with a result goes to NextSlice, and every other end goes to Recover first", () => {
    expect(states.HasResult.Type).toBe("Choice");
    expect(states.HasResult.Choices).toEqual([{ Variable: "$.session.turn.runId", IsPresent: true, Next: "NextSlice" }]);
    expect(states.HasResult.Default).toBe("Recover");
    // What the gate reads is what Init and ResetSession write: an empty object, which holds no runId.
    expect(states.Init.Parameters.session).toEqual({ turn: {}, failure: {} });
    expect(states.ResetSession.Parameters.session).toEqual({ turn: {}, failure: {} });
  });

  test("Recover has no Retry and a timeout of 150 s, drops its answer and its failure, and always goes on to NextSlice", () => {
    const r = states.Recover;
    expect(r.Type).toBe("Task");
    expect(r.Resource).toBe("arn:aws:states:::lambda:invoke");
    expect(r.Parameters).toEqual({
      FunctionName: "${RunSessionArn}",
      Payload: { op: "recover", "runId.$": "$.runId", "session.$": "$.session", "loop.$": "$.loop" },
    });
    expect(r.Retry).toBeUndefined();
    expect(r.TimeoutSeconds).toBe(150);
    expect(r.ResultPath).toBeNull();
    expect(r.ResultSelector).toBeUndefined();
    expect(r.Catch).toEqual([{ ErrorEquals: ["States.ALL"], ResultPath: null, Next: "NextSlice" }]);
    expect(r.Next).toBe("NextSlice");
  });

  test("the slice to start is the loop's, and Init starts the loop at slice 1 with nothing counted", () => {
    expect(start.Parameters.Payload["slice.$"]).toBe("$.loop.slice");
    expect(states.Init.Parameters.loop).toEqual({ slice: 1, lost: 0, empty: 0, continue: false });
  });

  test("a retry is for run-session's own transient errors and Lambda's, never for the state's heartbeat or timeout", () => {
    const retried = start.Retry.flatMap((r: any) => r.ErrorEquals);
    expect(retried).toEqual([
      "RunSessionConflict", "RunSessionUnavailable", "Lambda.ServiceException", "Lambda.TooManyRequestsException", "Lambda.SdkClientException",
    ]);
    expect(retried).not.toContain("States.ALL");
    expect(retried).not.toContain("States.HeartbeatTimeout");
    expect(retried).not.toContain("States.Timeout");
  });
});

describe("direct.asl.json: the slice loop", () => {
  const next = states.NextSlice;

  test("NextSlice asks run-session how the slice ended and keeps the answer as the loop", () => {
    expect(next.Resource).toBe("arn:aws:states:::lambda:invoke");
    expect(next.Parameters.Payload).toEqual({
      op: "next-slice", "runId.$": "$.runId", "staged.$": "$.staged.result", "session.$": "$.session", "loop.$": "$.loop",
    });
    expect(next.ResultPath).toBe("$.loop");
    expect(Object.keys(next.ResultSelector).sort()).toEqual(["continue.$", "empty.$", "endReason.$", "lost.$", "pauseS.$", "slice.$"]);
    expect(next.Next).toBe("SliceChoice");
  });

  test("a failure of NextSlice delivers what the loop left instead of blocking the run, which would lose the snapshot", () => {
    expect(next.Catch).toEqual([{ ErrorEquals: ["States.ALL"], ResultPath: "$.nextFailure", Next: "Plan" }]);
  });

  test("SliceChoice starts the next slice on continue and delivers otherwise", () => {
    // Issue 1420: no pause (0 s) goes straight through the Wait state; every pause is the callback task's (the review of run D1402fixfix:
    // the pause holds no Lambda), with the Wait state as its fallback.
    expect(states.SliceChoice.Choices).toEqual([
      { And: [{ Variable: "$.loop.continue", BooleanEquals: true }, { Variable: "$.loop.pauseS", NumericLessThanEquals: 0 }], Next: "Pause" },
      { Variable: "$.loop.continue", BooleanEquals: true, Next: "PauseCheck" },
    ]);
    expect(states.SliceChoice.Default).toBe("Plan");
  });

  test("d1402fixfixfixfix_PauseCheck tries a store failure of its writer again with backoff before it falls to Pause", () => {
    // Issue 1420, ruling 4 of the fourth round of review: run-session's own errors of `pause-wait` (RunSessionUnavailable: the table
    // throttled or answered 5xx; RunSessionConflict) are tried again, 2 s doubling, three tries, each with a new token that the writer stores
    // over the one before. Lambda's own errors keep their retrier; the cancel and the pause's end are never retried.
    const pc = states.PauseCheck;
    expect(pc.Retry).toHaveLength(2);
    expect(pc.Retry[1]).toEqual({
      ErrorEquals: ["RunSessionUnavailable", "RunSessionConflict"], IntervalSeconds: 2, MaxAttempts: 3, BackoffRate: 2, JitterStrategy: "FULL",
    });
    const retried = pc.Retry.flatMap((r: any) => r.ErrorEquals);
    for (const e of ["States.Timeout", "RunSessionCancelled", "States.ALL", "States.TaskFailed"]) expect(retried, e).not.toContain(e);
  });

  test("d1402fixfixfix_PauseCheck waits the whole pause as a callback task that holds no Lambda, and its ends go on to the next start", () => {
    const pc = states.PauseCheck;
    expect(pc.Type).toBe("Task");
    expect(pc.Resource).toBe("arn:aws:states:::lambda:invoke.waitForTaskToken");
    expect(pc.Parameters).toEqual({
      FunctionName: "${RunSessionArn}",
      Payload: { op: "pause-wait", "runId.$": "$.runId", "taskToken.$": "$$.Task.Token", "loop.$": "$.loop" },
    });
    // The pause is the task's timeout, and its time-out is the normal end of the pause.
    expect(pc.TimeoutSecondsPath).toBe("$.loop.pauseS");
    expect(pc.TimeoutSeconds).toBeUndefined();
    expect(pc.HeartbeatSeconds).toBeUndefined();
    expect(pc.ResultPath).toBeNull();
    expect(pc.ResultSelector).toBeUndefined();
    expect(pc.Next).toBe("ResetSession");
    // Lambda's own errors are tried again, each try with a new token; never the pause's end or a cancel. Issue 1420, ruling 4 of the fourth
    // round of review: so is a store failure of the writer (the d1402fixfixfixfix_ test above).
    expect(pc.Retry).toEqual([
      { ErrorEquals: ["Lambda.TooManyRequestsException", "Lambda.ServiceException", "Lambda.SdkClientException"], IntervalSeconds: 1, MaxAttempts: 2, BackoffRate: 2, JitterStrategy: "FULL" },
      { ErrorEquals: ["RunSessionUnavailable", "RunSessionConflict"], IntervalSeconds: 2, MaxAttempts: 3, BackoffRate: 2, JitterStrategy: "FULL" },
    ]);
    // The time-out and the named cancel error end the pause and go on to the next start, which reads the cancel flag; any other error leaves
    // the pause to the Wait state, never a catch-all to the next start.
    expect(pc.Catch).toEqual([
      { ErrorEquals: ["States.Timeout", "RunSessionCancelled"], ResultPath: null, Next: "ResetSession" },
      { ErrorEquals: ["States.ALL"], ResultPath: null, Next: "Pause" },
    ]);
  });

  test("d1402fix_Pause waits the seconds NextSlice wrote into the loop, then goes on to ResetSession", () => {
    expect(states.Pause).toEqual({ Type: "Wait", Comment: states.Pause.Comment, SecondsPath: "$.loop.pauseS", Next: "ResetSession" });
    expect(next.ResultSelector["pauseS.$"]).toBe("$.Payload.pauseS");
  });

  test("ResetSession clears the session result and keeps the loop, the run and what Prepare and StageRepo made", () => {
    expect(states.ResetSession.Parameters).toEqual({
      "runId.$": "$.runId", "prep.$": "$.prep", "staged.$": "$.staged", "loop.$": "$.loop",
      session: { turn: {}, failure: {} }, prOut: {}, prFailure: {},
    });
  });

  test("Plan is told where the loop ended", () => {
    expect(states.Plan.Parameters.Payload["loop.$"]).toBe("$.loop");
  });
});

describe("direct.asl.json: retries, catches and timeouts", () => {
  const lambdaTasks = names.filter((n) => states[n].Type === "Task");

  test("every Task sets a timeout, below the machine's", () => {
    for (const n of lambdaTasks) {
      // Issue 1420 (the review of run D1402fixfix): the one timeout read from the state is the pause's, at most 900 s (run-session's
      // MAX_PAUSE_S, pinned in crates/run-session/tests/d1402fixfixfix_pause_callback.rs); every other Task has a fixed one.
      if (n === "PauseCheck") {
        expect(states[n].TimeoutSecondsPath, n).toBe("$.loop.pauseS");
        continue;
      }
      const t = states[n].TimeoutSeconds;
      expect(t, n).toBeGreaterThan(0);
      expect(t, n).toBeLessThan(def.TimeoutSeconds!);
    }
    expect(states.Package.TimeoutSeconds).toBe(900);
  });

  test("every Task catches States.ALL, so no failure ends the execution inside a state that has nowhere to go", () => {
    for (const n of lambdaTasks) {
      const all = (states[n].Catch ?? []).filter((c: any) => c.ErrorEquals.includes("States.ALL"));
      expect(all.length, n).toBe(1);
      expect((states[n].Catch as any[]).at(-1).ErrorEquals, `${n}: States.ALL last`).toContain("States.ALL");
    }
  });

  test("Blocked, the last resort, catches into a Fail state that carries the cause: a function that cannot answer fails the execution with a reason", () => {
    expect(states.Blocked.Catch).toEqual([{ ErrorEquals: ["States.ALL"], ResultPath: "$.blockedFailure", Next: "RunMachineFailed" }]);
    expect(states.RunMachineFailed).toMatchObject({ Type: "Fail", Error: "RunSessionUnreachable", CausePath: "$.blockedFailure.Cause" });
    expect(states.RunMachineFailed.Next).toBeUndefined();
  });

  // Issue 1527: the Tasks behind Finalize. The run is delivered there, so none of their catches may lead to Blocked.
  const afterDelivery = ["AwaitReport", "AddReport", "PackageReport", "PostReport", "ReportAdded"];

  test("the states behind Finalize: no failure blocks a delivered run, and only the stop of the machine and the last word fail the execution", () => {
    const catches = Object.fromEntries(afterDelivery.map((n) => [n, states[n].Catch.map((c: any) => [c.ErrorEquals, c.ResultPath, c.Next])]));
    expect(catches).toEqual({
      AwaitReport: [[["States.ALL"], null, "AddReport"]],
      AddReport: [[["States.ALL"], "$.blockedFailure", "RunMachineFailed"]],
      PackageReport: [[["States.ALL"], null, "ReportHasPr"]],
      PostReport: [[["States.ALL"], null, "ReportAdded"]],
      ReportAdded: [[["States.ALL"], "$.blockedFailure", "RunMachineFailed"]],
    });
    // The history of the longest run leaves these attempts and no more (crates/run-session/tests/d1395bfix_history_budget.rs).
    expect(afterDelivery.map((n) => states[n].Retry.map((r: any) => r.MaxAttempts))).toEqual([[1], [3], [1], [1], [1]]);
    expect(states.Finalize.Next).toBe("ReportFollows");
    expect(states.ReportFollows.Default).toBe("Delivered");
    expect(states.Delivered).toEqual({ Type: "Succeed" });
  });

  const planningWait = (c: any) => c.ErrorEquals.length === 1 && ["Throttled", "Lambda.TooManyRequestsException"].includes(c.ErrorEquals[0]);

  test("a failed pull request push does not block; every other catch lands in Blocked, Plan or the slice decision, except the one from Name into Prepare, the one from ScoreRisk into HasPr and (issue 1395) the Throttled catch of the planning steps into Prepare", () => {
    expect(states.PushPullRequest.Catch[0].Next).toBe("PrFailed");
    expect(states.PushPullRequest.Catch[0].ResultPath).toBe("$.prFailure");
    for (const n of lambdaTasks) {
      if (n === "PushPullRequest" || n === "StartSession" || n === "Recover" || n === "NextSlice" || n === "Blocked" || n === "Name" || n === "ScoreRisk" || n === "PauseCheck" || afterDelivery.includes(n)) continue;
      // Issue 1395: the planning steps' Throttled catch and (issue 1395 part two) their catch of Lambda's throttle are the planning wait, pinned
      // below; every other catch of theirs lands in Blocked. Prepare's catch of Lambda's throttle goes to PlanningPause, the same wait.
      if (n === "CreateRepo" || n === "StageRepo" || n === "Prepare") {
        for (const c of states[n].Catch.filter((c: any) => !planningWait(c))) expect(c.Next, n).toBe("Blocked");
        continue;
      }
      for (const c of states[n].Catch ?? []) expect(c.Next, n).toBe("Blocked");
    }
    // The one exception: a label is not worth a blocked run, so a Name that fails goes on to Prepare with the input it had.
    const exceptions = lambdaTasks.flatMap((n) => (states[n].Catch ?? []).filter((c: any) => !planningWait(c) && !afterDelivery.includes(n) && !["Blocked", "Plan", "HasResult", "NextSlice", "PrFailed", "RunMachineFailed"].includes(c.Next)).map((c: any) => `${n} -> ${c.Next}`));
    // Issue 1395: a CodeCommit throttle at planning waits and tries again (Prepare's op answers the pause, the Wait state PlanningWait
    // sleeps it), so it never blocks the run; so does Lambda's throttle of a planning step's invoke (issue 1395 part two).
    const waits = lambdaTasks.flatMap((n) => (states[n].Catch ?? []).filter(planningWait).map((c: any) => `${n} -> ${c.Next}`));
    expect(waits).toEqual(["Prepare -> PlanningPause", "CreateRepo -> Prepare", "CreateRepo -> Prepare", "StageRepo -> Prepare", "StageRepo -> Prepare"]);
    // Issue 762: the model's part of the risk report is not worth a blocked run either, so a ScoreRisk that fails goes on to HasPr. Issue
    // 1420: a PauseCheck that fails leaves the pause to Pause.
    // The review of the fix of issue 1402: the end of a pause (its time-out or a cancel) goes on to ResetSession and the next start.
    expect(exceptions).toEqual(["Name -> Prepare", "PauseCheck -> ResetSession", "PauseCheck -> Pause", "ScoreRisk -> HasPr"]);
  });

  test("the run-session ops retry its conflict, its unavailability and Lambda's errors; the delivery Lambdas their Unavailable", () => {
    const rs = ["RunSessionConflict", "RunSessionUnavailable", "Lambda.ServiceException", "Lambda.TooManyRequestsException", "Lambda.SdkClientException"];
    const rd = ["Unavailable", "Lambda.ServiceException", "Lambda.TooManyRequestsException", "Lambda.SdkClientException"];
    for (const n of ["Prepare", "NextSlice", "Repair", "Plan", "Finalize", "Blocked"]) {
      expect(states[n].Retry, n).toEqual([expect.objectContaining({ ErrorEquals: rs, IntervalSeconds: 2, MaxAttempts: 6, BackoffRate: 2 })]);
    }
    for (const n of ["CreateRepo", "StageRepo", "ValidateBundle", "PushPullRequest"]) {
      expect(states[n].Retry, n).toEqual([expect.objectContaining({ ErrorEquals: rd, IntervalSeconds: 5, MaxAttempts: 5, BackoffRate: 2 })]);
    }
    expect(states.Package.Retry[0]).toMatchObject({ ErrorEquals: rd, IntervalSeconds: 5, MaxAttempts: 4, BackoffRate: 2 });
  });

  test("which function each Task calls", () => {
    const fn = (n: string) => states[n].Parameters.FunctionName;
    expect(["Name", "Prepare", "StartSession", "Recover", "NextSlice", "Repair", "Plan", "Finalize", "Blocked"].map(fn)).toEqual(Array(9).fill("${RunSessionArn}"));
    expect(["CreateRepo", "StageRepo", "PushPullRequest"].map(fn)).toEqual(Array(3).fill("${RepoGatewayArn}"));
    expect(fn("ValidateBundle")).toBe("${BundleValidatorArn}");
    expect(fn("Package")).toBe("${PackagerArn}");
    const ops = Object.fromEntries(["Name", "Prepare", "StartSession", "Recover", "NextSlice", "Repair", "Plan", "Finalize", "Blocked"].map((n) => [n, states[n].Parameters.Payload.op]));
    expect(ops).toEqual({ Name: "name-run", Prepare: "prepare", StartSession: "start-session", Recover: "recover", NextSlice: "next-slice", Repair: "plan-repair", Plan: "plan-delivery", Finalize: "finalize", Blocked: "mark-blocked" });
  });
});

/** The paths a state's Parameters read with `.$`, including the arguments of States.JsonMerge. */
function reads(params: unknown): string[] {
  const out: string[] = [];
  const walk = (v: any) => {
    if (Array.isArray(v)) return v.forEach(walk);
    if (v && typeof v === "object") {
      for (const [k, x] of Object.entries(v)) {
        if (k.endsWith(".$") && typeof x === "string") {
          if (x.startsWith("States.")) out.push(...[...x.matchAll(/\$[A-Za-z0-9_.]*/g)].map((m) => m[0]));
          else out.push(x);
        } else walk(x);
      }
    }
  };
  walk(params);
  return out.filter((p) => p !== "$" && !p.startsWith("$$"));
}

/** The paths a Pass state's Parameters (or an object result) define, nested constants included. */
function defined(params: any, base = "$"): string[] {
  const out: string[] = [];
  for (const [k, v] of Object.entries(params ?? {})) {
    const key = k.replace(/\.\$$/, "");
    out.push(`${base}.${key}`);
    if (!k.endsWith(".$") && v && typeof v === "object" && !Array.isArray(v)) out.push(...defined(v, `${base}.${key}`));
  }
  return out;
}

describe("direct.asl.json: every path a Parameters block reads is written on every path that reaches the state", () => {
  type Defs = Set<string>;
  // Forward data flow: the paths certainly written when a state is entered. The graph has one cycle (the slice loop), so the walk repeats until
  // no entry set shrinks any more (a "must be written" analysis only ever loses paths).
  const entry = new Map<string, Defs>();
  const order: string[] = [];
  const seen = new Set<string>();
  const topo = (n: string) => {
    if (seen.has(n)) return;
    seen.add(n);
    targets(states[n]).forEach(topo);
    order.unshift(n);
  };
  topo(def.StartAt);

  const outgoing = (n: string, inDefs: Defs): { to: string; defs: Defs }[] => {
    const st = states[n];
    const ok = new Set(inDefs);
    if (st.Type === "Task") {
      const path = st.ResultPath as string | undefined;
      if (path) {
        ok.add(path);
        for (const k of Object.keys(st.ResultSelector ?? {})) ok.add(`${path}.${k.replace(/\.\$$/, "")}`);
      } else if (path === undefined && st.ResultSelector) {
        // Issue 1527: without a ResultPath the selected result replaces the whole state (AddReport); a catch keeps the input.
        const made = new Set(Object.keys(st.ResultSelector).map((k) => `$.${k.replace(/\.\$$/, "")}`));
        return [{ to: st.Next, defs: made }, ...(st.Catch ?? []).map((c: any) => ({ to: c.Next, defs: new Set([...inDefs, c.ResultPath]) }))];
      }
    } else if (st.Type === "Pass") {
      const written = defined(st.Parameters ?? (st.Result ? { x: 1 } : {}));
      if (st.ResultPath) {
        ok.add(st.ResultPath);
        for (const w of written.filter(() => st.Parameters)) ok.add(w.replace("$.", `${st.ResultPath}.`));
      } else if (st.Parameters) {
        return [{ to: st.Next, defs: new Set(written) }];
      }
    }
    const edges: { to: string; defs: Defs }[] = [];
    if (st.Next) edges.push({ to: st.Next, defs: ok });
    if (st.Default) edges.push({ to: st.Default, defs: ok });
    // A rule that holds only when a path is present (`IsPresent: true`, alone or as a member of its `And`) sends the run on with that path
    // written (issue 1395 part two: PlanningLeft goes to PlanningCount only with a waitLimit).
    for (const c of st.Choices ?? []) {
      const guarded = new Set(ok);
      for (const r of [c, ...(c.And ?? [])]) if (r.IsPresent === true && r.Variable) guarded.add(r.Variable);
      edges.push({ to: c.Next, defs: guarded });
    }
    for (const c of st.Catch ?? []) {
      const caught = new Set(inDefs);
      if (c.ResultPath) caught.add(c.ResultPath);
      edges.push({ to: c.Next, defs: caught });
    }
    return edges;
  };

  entry.set(def.StartAt, new Set(["$.runId"]));
  for (let changed = true; changed; ) {
    changed = false;
    for (const n of order) {
      const here = entry.get(n);
      if (!here) continue;
      for (const { to, defs } of outgoing(n, here)) {
        const prior = entry.get(to);
        const next = prior ? new Set([...prior].filter((p) => defs.has(p))) : new Set(defs);
        if (!prior || next.size !== prior.size) changed = true;
        entry.set(to, next);
      }
    }
  }
  const covered = (path: string, defs: Defs) => [...defs].some((d) => path === d || path.startsWith(`${d}.`));

  test("every state is analysed", () => {
    expect([...entry.keys()].sort()).toEqual([...names].sort());
  });

  for (const n of names) {
    const st = states[n];
    if (st.Type === "Choice" || !st.Parameters) continue;
    test(`${n} reads only paths written before it`, () => {
      for (const path of reads(st.Parameters)) {
        expect(covered(path, entry.get(n)!), `${n} reads ${path}; written: ${[...entry.get(n)!].sort().join(", ")}`).toBe(true);
      }
    });
  }

  test("a Choice on a value reads a path written before it", () => {
    // Issue 1420: a rule may be an `And` of rules; each of its rules is read as a rule of its own, in order (issue 1395 part two).
    for (const n of names.filter((x) => states[x].Type === "Choice")) {
      for (const c of states[n].Choices) {
        // Issue 1395 part two: the members of an `And` are read in order, so a path an earlier `IsPresent` member names counts as written
        // for the members after it; a context path (`$$.`) is no path of the state.
        const known = new Set(entry.get(n)!);
        for (const r of c.And ?? [c]) {
          if (r.IsPresent !== undefined) {
            if (r.IsPresent === true) known.add(r.Variable);
            continue;
          }
          for (const path of [r.Variable, ...Object.entries(r).filter(([k]) => k.endsWith("Path")).map(([, v]) => v as string)]) {
            if (path.startsWith("$$.")) continue;
            expect(covered(path, known), `${n} reads ${path}`).toBe(true);
          }
        }
      }
    }
  });

  test("the Fail state reads the cause its Catch wrote", () => {
    expect(covered(states.RunMachineFailed.CausePath, entry.get("RunMachineFailed")!)).toBe(true);
  });

  test("Init rebuilds the state with empty objects, never a null constant", () => {
    expect(states.Init.Parameters.session).toEqual({ turn: {}, failure: {} });
    expect(states.Init.Parameters.prFailure).toEqual({});
    expect(JSON.stringify(states.Init)).not.toContain("null");
  });
});
