import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";

// Issue 1395 part two, the review of its second round (ruling 2): the loop in which Lambda throttles the invoke of Prepare gets an end in
// the machine itself, with no count of tries. Every answer of prepare (the payloads before any throttle, every decision, and every prepare
// after a wait) writes the deadline (ISO 8601 UTC) and the history events left for the wait into the state ($.prep.result.waitLimit); on the path PlanningPause -> PlanningWait the Choice PlanningLeft
// sends the run to Blocked at or past that deadline, or when fewer events are left than one loop writes, and the Pass PlanningCount takes one
// loop's events off the count (States.MathAdd). crates/run-session/tests/d1395bfixfix_planning_wait.rs walks the same file over fakes.
const def = JSON.parse(readFileSync(new URL("../../statemachines/direct.asl.json", import.meta.url), "utf8")) as { States: Record<string, any> };
const s = def.States;
const names = Object.keys(s);
/** The events one loop writes: Prepare with all 7 attempts of its Retry (2 + 3 x 7), PlanningPause, PlanningLeft, PlanningCount and PlanningWait (2 each). */
const LOOP_EVENTS = 2 + 3 * 7 + 4 * 2;
const into = (target: string) =>
  names.filter((n) => [s[n].Next, s[n].Default, ...(s[n].Choices ?? []).map((c: any) => c.Next), ...(s[n].Catch ?? []).map((c: any) => c.Next)].includes(target)).sort();

describe("direct.asl.json: the end of the Lambda-throttle loop (issue 1395 part two)", () => {
  test("d1395bfixfix PlanningPause goes to PlanningLeft, which alone leads into PlanningCount", () => {
    expect(s.PlanningPause.Next).toBe("PlanningLeft");
    expect(s.PlanningLeft.Type).toBe("Choice");
    expect(into("PlanningLeft")).toEqual(["PlanningPause"]);
    expect(into("PlanningCount")).toEqual(["PlanningLeft"]);
    expect(into("PlanningWait")).toEqual(["NeedsRepo", "PlanningCount", "PlanningLeft"]);
  });

  test("d1395bfixfix PlanningLeft blocks at or past the deadline, and when the history has no room for another loop; with no limit in the state it goes on", () => {
    expect(s.PlanningLeft.Choices).toEqual([
      {
        And: [
          { Variable: "$.prep.result.waitLimit.deadline", IsPresent: true },
          { Variable: "$$.State.EnteredTime", TimestampGreaterThanEqualsPath: "$.prep.result.waitLimit.deadline" },
        ],
        Next: "Blocked",
      },
      {
        And: [
          { Variable: "$.prep.result.waitLimit.eventsLeft", IsPresent: true },
          { Variable: "$.prep.result.waitLimit.eventsLeft", NumericLessThan: LOOP_EVENTS },
        ],
        Next: "Blocked",
      },
      { Variable: "$.prep.result.waitLimit", IsPresent: true, Next: "PlanningCount" },
    ]);
    expect(s.PlanningLeft.Default).toBe("PlanningWait");
  });

  test("d1395bfixfix PlanningCount takes one loop's events off the count and keeps the deadline", () => {
    expect(s.PlanningCount).toEqual({
      Type: "Pass",
      Comment: expect.any(String),
      Parameters: {
        "deadline.$": "$.prep.result.waitLimit.deadline",
        "eventsLeft.$": `States.MathAdd($.prep.result.waitLimit.eventsLeft, -${LOOP_EVENTS})`,
      },
      ResultPath: "$.prep.result.waitLimit",
      Next: "PlanningWait",
    });
    // The loop's own events: Prepare's Retry is the one the count assumes.
    expect(s.Prepare.Retry).toEqual([expect.objectContaining({ MaxAttempts: 6 })]);
  });

  test("d1395bfixfix the two intrinsic functions of the machine are States.JsonMerge and, in PlanningCount alone, States.MathAdd", () => {
    const text = JSON.stringify(def);
    expect([...new Set([...text.matchAll(/States\.([A-Za-z]+)\(/g)].map((m) => m[1]))].sort()).toEqual(["JsonMerge", "MathAdd"]);
    expect(names.filter((n) => JSON.stringify(s[n]).includes("States.MathAdd("))).toEqual(["PlanningCount"]);
  });
});
