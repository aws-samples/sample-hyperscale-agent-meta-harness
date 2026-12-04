import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";

// Issue 1145: statemachines/direct-hold.asl.json, the machine that holds a run the stage starts itself. control-api starts one execution
// per held run, named after the run, in place of the run machine's; run-session's op hold-check decides each look
// (crates/run-session/tests/i1145_hold.rs tests the decisions).
const ASL = new URL("../../statemachines/direct-hold.asl.json", import.meta.url);
const text = readFileSync(ASL, "utf8");
const def = JSON.parse(text) as { StartAt: string; Comment: string; States: Record<string, any> };
const s = def.States;

describe("direct-hold.asl.json", () => {
  test("i1145 six states: a look, its word, a sleep to the time the look names, a pause after a failed look, the launch and the end", () => {
    expect(Object.keys(s).sort()).toEqual(["Backoff", "Check", "Decide", "Done", "Launch", "Sleep"]);
    expect(def.StartAt).toBe("Check");
    expect(def.Comment.startsWith("hamh-direct-hold: ")).toBe(true);
    expect(s.Done.Type).toBe("Succeed");
  });

  test("i1145 the look asks run-session with the run and the count and keeps the word, the next time and the count at $.hold", () => {
    expect(s.Check.Resource).toBe("arn:aws:states:::lambda:invoke");
    expect(s.Check.Parameters).toEqual({
      FunctionName: "${RunSessionArn}",
      Payload: { op: "hold-check", "runId.$": "$.runId", "checks.$": "$.hold.checks" },
    });
    expect(s.Check.ResultSelector).toEqual({ "state.$": "$.Payload.state", "next.$": "$.Payload.next", "checks.$": "$.Payload.checks" });
    expect(s.Check.ResultPath).toBe("$.hold");
    expect(s.Check.Next).toBe("Decide");
  });

  test("i1145 wait sleeps until the time the look names, start launches, anything else ends", () => {
    expect(s.Decide.Choices).toEqual([
      { Variable: "$.hold.state", StringEquals: "wait", Next: "Sleep" },
      { Variable: "$.hold.state", StringEquals: "start", Next: "Launch" },
    ]);
    expect(s.Decide.Default).toBe("Done");
    expect(s.Sleep).toMatchObject({ Type: "Wait", TimestampPath: "$.hold.next", Next: "Check" });
  });

  test("i1145 a failed look or launch waits the stage's pause and looks again; a refusal of the look ends the hold", () => {
    // The pause is harness_protocol::direct::HOLD_LOOK_AGAIN_S, control-api's Retry-After of a start refused under a deploy.
    expect(s.Backoff).toMatchObject({ Type: "Wait", Seconds: 120, Next: "Check" });
    expect(s.Check.Catch).toEqual([
      { ErrorEquals: ["RunSessionInvalid"], ResultPath: "$.failure", Next: "Done" },
      { ErrorEquals: ["States.ALL"], ResultPath: "$.failure", Next: "Backoff" },
    ]);
    expect(s.Launch.Catch.at(-1)).toEqual({ ErrorEquals: ["States.ALL"], ResultPath: "$.failure", Next: "Backoff" });
    // run-session's transient errors are retried as the run machine retries them.
    const run = JSON.parse(readFileSync(new URL("../../statemachines/direct.asl.json", import.meta.url), "utf8"));
    expect(s.Check.Retry).toEqual(run.States.Prepare.Retry);
  });

  test("i1145 the launch starts the run machine's execution named after the run with the run id alone; a closed one of that name means started", () => {
    expect(s.Launch.Resource).toBe("arn:aws:states:::states:startExecution");
    expect(s.Launch.Parameters).toEqual({ StateMachineArn: "${RunMachineArn}", "Name.$": "$.runId", Input: { "runId.$": "$.runId" } });
    expect(s.Launch.Retry[0]).toEqual({ ErrorEquals: ["StepFunctions.ExecutionAlreadyExistsException"], MaxAttempts: 0 });
    expect(s.Launch.Catch[0]).toEqual({
      ErrorEquals: ["StepFunctions.ExecutionAlreadyExistsException"], ResultPath: "$.launched", Next: "Done",
    });
    expect(s.Launch.Next).toBe("Done");
  });

  test("i1145 the substitutions are run-session and the run machine, and no comment claims the harness checked the work", () => {
    expect([...new Set(text.match(/\$\{[A-Za-z]+\}/g) ?? [])].sort()).toEqual(["${RunMachineArn}", "${RunSessionArn}"]);
    const comments = Object.values(s).map((x: any) => x.Comment ?? "").join(" ") + def.Comment;
    for (const banned of ["verified", "tested", "gated", "evaluated"]) {
      expect(new RegExp(`\\b${banned}\\b`, "i").test(comments), banned).toBe(false);
    }
  });
});
