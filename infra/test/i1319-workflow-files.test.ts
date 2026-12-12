import { describe, expect, test } from "vitest";
import { resolveStageSettings, stageConfig } from "../lib/config.ts";
import { entryOptions } from "../lib/entry.ts";
import { phase2Images, resourcesOf, template } from "./helpers.ts";

// Issue 1319: the stage setting HAMH_DELIVERY_WORKFLOW_FILES lets the delivery of every repository run of the stage take files under
// .github/workflows/. control-api reads it as the variable of the same name (crates/control-api/src/direct.rs `workflow_files_from_lookup`,
// `on` or `off`); the CDK app gives the function the variable only when it is on, so a stage that keeps the default has the function's
// environment of the release before.
const FIXTURE_LAMBDA_DIR = new URL("./fixtures/lambda", import.meta.url).pathname;
const ENV = { HAMH_LAMBDA_DIR: FIXTURE_LAMBDA_DIR };

const controlApiEnv = (settings?: { deliveryWorkflowFiles?: string }) => {
  const t = template("direct", "control", { ...phase2Images("direct"), ...(settings === undefined ? {} : { settings }) });
  const fn = Object.values(resourcesOf(t, "AWS::Lambda::Function")).map((r) => r.Properties as any)
    .find((p) => p.FunctionName === "hamh-direct-control-api")!;
  return fn.Environment.Variables as Record<string, unknown>;
};

describe("i1319: HAMH_DELIVERY_WORKFLOW_FILES, workflow files in the pull requests of a backend", () => {
  test("unset and off, the control-api function gets no variable, so a repository delivery refuses workflow files", () => {
    expect(controlApiEnv()).not.toHaveProperty("HAMH_DELIVERY_WORKFLOW_FILES");
    expect(controlApiEnv({ deliveryWorkflowFiles: "off" })).not.toHaveProperty("HAMH_DELIVERY_WORKFLOW_FILES");
    expect(resolveStageSettings({}).deliveryWorkflowFiles).toBeUndefined();
  });

  test("on, the function carries the word on", () => {
    expect(controlApiEnv({ deliveryWorkflowFiles: "on" })).toHaveProperty("HAMH_DELIVERY_WORKFLOW_FILES", "on");
    expect(stageConfig("direct", resolveStageSettings({ deliveryWorkflowFiles: " ON " })).deliveryWorkflowFiles).toBe(true);
  });

  test("on or off in any letter case; any other word throws and names the variable", () => {
    for (const bad of ["yes", "1", "true", "onn", "default"]) {
      expect(() => resolveStageSettings({ deliveryWorkflowFiles: bad }), bad).toThrow(/HAMH_DELIVERY_WORKFLOW_FILES=".*" is not one of off, on/);
    }
  });

  test("the entry reads the variable of the deploy", () => {
    expect(entryOptions({ ...ENV, HAMH_DELIVERY_WORKFLOW_FILES: " on " }).settings).toEqual({ deliveryWorkflowFiles: "on" });
  });
});
