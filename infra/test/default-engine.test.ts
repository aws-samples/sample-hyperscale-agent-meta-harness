// The stage's own default engine (issue 1065). The optional `defaultEngine` of the account-file entry names an engine this release deploys (`cline` or
// `opencode`). The CDK app hands it to the control-api Lambda as `HAMH_DEFAULT_ENGINE`, which `GET /v1/direct/models` serves as the list's `defaultEngine`,
// and the control stack prints it as the output `DefaultEngine` so that an update of the stage keeps it. Without it nothing changes: no variable and no output.
import { describe, expect, test, vi } from "vitest";
import * as config from "../lib/config.ts";
import { THREE_ACCOUNTS, withEnv, writeAccountsFile } from "./accounts-three.ts";

const withEngine = (value: unknown) => ({
  ...THREE_ACCOUNTS,
  accounts: THREE_ACCOUNTS.accounts.map((a: any) => (a.role === "active" ? { ...a, defaultEngine: value } : a)),
});
const active = (doc: any) => config.selectTarget(doc, {});

type Json = { Resources: Record<string, { Type: string; Properties: any }>; Outputs?: Record<string, { Value: unknown }> };
async function controlUnder(doc: unknown): Promise<Json> {
  return withEnv({ HAMH_ACCOUNTS_FILE: writeAccountsFile(doc), HAMH_AWS_PROFILE: undefined, HAMH_NO_DEPRECATION_NOTICES: "1" }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const { Template } = await import("aws-cdk-lib/assertions");
    const stack = buildApp({ stage: "direct" }).node.children.find((c) => (c as { stackName?: string }).stackName === "hamh-direct-control");
    return Template.fromStack(stack as any).toJSON() as Json;
  });
}
const controlApiEnv = (json: Json) =>
  Object.values(json.Resources).find((r) => r.Type === "AWS::Lambda::Function" && r.Properties.FunctionName === "hamh-direct-control-api")!.Properties.Environment.Variables;

describe("the stage's default engine", () => {
  test("i1065: the engines a stage may name are the engines this release deploys, and the entry keeps the one it names", () => {
    expect([...config.STAGE_DEFAULT_ENGINES]).toEqual([...config.RUN_ENGINE_SET]);
    for (const id of config.STAGE_DEFAULT_ENGINES) expect(active(withEngine(id)).defaultEngine).toBe(id);
    expect(active(THREE_ACCOUNTS).defaultEngine).toBeUndefined();
  });

  test("i1065: a value that is no engine id is refused with the field's name", () => {
    for (const bad of ["no-such-engine", "Cline", "OpenCode", "", 5, null, ["cline"]]) {
      expect(() => active(withEngine(bad)), JSON.stringify(bad)).toThrow(/defaultEngine/);
    }
  });

  test("i1065: the control-api function gets HAMH_DEFAULT_ENGINE and the control stack prints DefaultEngine", async () => {
    const json = await controlUnder(withEngine("opencode"));
    expect(controlApiEnv(json).HAMH_DEFAULT_ENGINE).toBe("opencode");
    expect(json.Outputs?.DefaultEngine?.Value).toBe("opencode");
  });

  test("i1065: without the setting the function has no such variable and the stack no such output", async () => {
    const json = await controlUnder(THREE_ACCOUNTS);
    expect(controlApiEnv(json)).not.toHaveProperty("HAMH_DEFAULT_ENGINE");
    expect(json.Outputs ?? {}).not.toHaveProperty("DefaultEngine");
  });
});
