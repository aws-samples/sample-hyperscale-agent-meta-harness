import { describe, expect, test } from "vitest";
import { resolveStageSettings, stageConfig } from "../lib/config.ts";
import { entryOptions } from "../lib/entry.ts";
import { phase2Images, resourcesOf, template } from "./helpers.ts";

// Issue 859, point 4: the limit of the release-label read of control-api (crates/control-api/src/version.rs, `RELEASE_LABEL_READ_MS`, whole
// milliseconds from 100 to 5000, 500 when unset) is a stage setting, `HAMH_RELEASE_LABEL_READ_MS`, that a deploy passes to the function.
const FIXTURE_LAMBDA_DIR = new URL("./fixtures/lambda", import.meta.url).pathname;
const ENV = { HAMH_LAMBDA_DIR: FIXTURE_LAMBDA_DIR };

const controlApiEnv = (settings?: { releaseLabelReadMs?: string }) => {
  const t = template("direct", "control", { ...phase2Images("direct"), ...(settings === undefined ? {} : { settings }) });
  const fn = Object.values(resourcesOf(t, "AWS::Lambda::Function")).map((r) => r.Properties as any)
    .find((p) => p.FunctionName === "hamh-direct-control-api")!;
  return fn.Environment.Variables as Record<string, unknown>;
};

describe("i859: HAMH_RELEASE_LABEL_READ_MS, the limit of the release-label read", () => {
  test("unset, the control-api function gets no variable, so it keeps its 500 ms", () => {
    expect(controlApiEnv()).not.toHaveProperty("RELEASE_LABEL_READ_MS");
    expect(resolveStageSettings({}).releaseLabelReadMs).toBeUndefined();
  });

  test("set, the function carries the milliseconds as text", () => {
    expect(controlApiEnv({ releaseLabelReadMs: "2000" })).toHaveProperty("RELEASE_LABEL_READ_MS", "2000");
    expect(stageConfig("direct", resolveStageSettings({ releaseLabelReadMs: " 100 " })).releaseLabelReadMs).toBe(100);
  });

  test("whole milliseconds from 100 to 5000 at both ends; any other word throws and names the variable", () => {
    for (const ok of ["100", "5000"]) expect(resolveStageSettings({ releaseLabelReadMs: ok }).releaseLabelReadMs).toBe(Number(ok));
    for (const bad of ["0", "99", "5001", "1s", "1.5", "-1", "soon"]) {
      expect(() => resolveStageSettings({ releaseLabelReadMs: bad }), bad).toThrow(/HAMH_RELEASE_LABEL_READ_MS=".*" is not whole milliseconds from 100 to 5000/);
    }
  });

  test("the entry reads the variable of the deploy", () => {
    expect(entryOptions({ ...ENV, HAMH_RELEASE_LABEL_READ_MS: " 1500 " }).settings).toEqual({ releaseLabelReadMs: "1500" });
  });
});
