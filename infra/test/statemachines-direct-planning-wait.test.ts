import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";

// Issue 1395 part two: the planning wait is slept by the run machine in its own Wait state, never inside a Lambda call, and
// a Lambda throttle of a planning step waits too instead of blocking the run. crates/run-session/tests/d1395bfix_planning_wait.rs walks
// the same file over fakes.
const def = JSON.parse(readFileSync(new URL("../../statemachines/direct.asl.json", import.meta.url), "utf8")) as { States: Record<string, any> };
const s = def.States;
const names = Object.keys(s);
const LAMBDA_THROTTLE = "Lambda.TooManyRequestsException";

describe("direct.asl.json: the planning wait (issue 1395 part two)", () => {
  test("d1395bfix the Wait state of the planning wait is PlanningWait: it sleeps the pause prepare answered and goes back to Prepare", () => {
    // The other Wait state is `Pause` of the session loop (issue 1402), after it in the definition.
    expect(names.filter((n) => s[n].Type === "Wait")).toEqual(["PlanningWait", "Pause"]);
    expect(s.PlanningWait).toMatchObject({ Type: "Wait", SecondsPath: "$.prep.result.wait.pauseS", Next: "Prepare" });
    expect(s.PlanningWait.Seconds).toBeUndefined();
  });

  test("d1395bfix NeedsRepo sends an answer of prepare that holds a pause to PlanningWait before anything else", () => {
    expect(s.NeedsRepo.Choices[0]).toEqual({ Variable: "$.prep.result.wait", IsPresent: true, Next: "PlanningWait" });
    expect(s.NeedsRepo.Choices.slice(1)).toEqual([{ Variable: "$.prep.result.newRepo", IsPresent: true, Next: "CreateRepo" }]);
    expect(s.NeedsRepo.Default).toBe("StageRepo");
  });

  test("d1395bfix a Lambda throttle of a planning step that outlasts its Retry waits: the steps go back to Prepare, Prepare to PlanningPause", () => {
    for (const n of ["CreateRepo", "StageRepo"]) {
      expect(s[n].Catch.slice(0, 2), n).toEqual([
        { ErrorEquals: ["Throttled"], ResultPath: "$.throttled", Next: "Prepare" },
        { ErrorEquals: [LAMBDA_THROTTLE], ResultPath: "$.throttled", Next: "Prepare" },
      ]);
    }
    expect(s.Prepare.Catch).toEqual([
      { ErrorEquals: [LAMBDA_THROTTLE], ResultPath: "$.prepThrottled", Next: "PlanningPause" },
      { ErrorEquals: ["States.ALL"], ResultPath: "$.failure", Next: "Blocked" },
    ]);
  });

  test("d1395bfix PlanningPause writes the stage's pause of 120 s (HOLD_LOOK_AGAIN_S) where PlanningWait reads it, and holds no other step", () => {
    expect(s.PlanningPause).toEqual({
      Type: "Pass",
      Comment: expect.any(String),
      Result: { pauseS: 120, unreachable: true },
      ResultPath: "$.prep.result.wait",
      // Issue 1395 part two: by PlanningLeft, which ends the loop at the deadline or when the history has no room.
      Next: "PlanningLeft",
    });
    expect(names.filter((n) => [s[n].Next, s[n].Default, ...(s[n].Choices ?? []).map((c: any) => c.Next), ...(s[n].Catch ?? []).map((c: any) => c.Next)].includes("PlanningPause"))).toEqual(["Prepare"]);
    expect(names.filter((n) => [s[n].Next, ...(s[n].Choices ?? []).map((c: any) => c.Next)].includes("PlanningWait")).sort()).toEqual(["NeedsRepo", "PlanningCount"]);
    // Issue 1395 part two: PlanningLeft reaches it by its Default (statemachines-direct-planning-bound.test.ts).
    expect(s.PlanningLeft.Default).toBe("PlanningWait");
  });

  test("d1395bfix no state's comment says that prepare waits inside its call", () => {
    expect(s.Prepare.Comment).not.toMatch(/waits a jittered pause/);
    expect(s.Prepare.Comment).not.toMatch(/most tries/);
  });
});
