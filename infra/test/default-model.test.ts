// The stage's own default model (issue 1065). The optional `defaultModel` of the account-file entry names the `id` of a selectable model of the default engine in
// engine/catalog/models.json. The CDK app hands it to the control-api Lambda as `HAMH_DEFAULT_MODEL`, which `GET /v1/direct/models` serves as the list's default, and the
// control stack prints it as the output `DefaultModel` so that an update of the stage keeps it. Without it nothing changes: no variable and no output.
import { describe, expect, test, vi } from "vitest";
import * as config from "../lib/config.ts";
import { THREE_ACCOUNTS, withEnv, writeAccountsFile } from "./accounts-three.ts";

const OPUS = "us.anthropic.claude-opus-5-5";
const withDefault = (value: unknown) => ({
  ...THREE_ACCOUNTS,
  accounts: THREE_ACCOUNTS.accounts.map((a: any) => (a.role === "active" ? { ...a, defaultModel: value } : a)),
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

describe("the stage's default model", () => {
  test("i1065: every selectable model of the default engine may be the stage's default, and the entry keeps it", () => {
    const ids = config.selectableDefaultModels();
    expect(ids).toContain(OPUS);
    for (const id of ids) expect(active(withDefault(id)).defaultModel).toBe(id);
    expect(active(THREE_ACCOUNTS).defaultModel).toBeUndefined();
  });

  test("i1065: a value that is no selectable id of the default engine is refused with the field's name", () => {
    for (const bad of ["no-such-model", "opus", "", 5, null, [OPUS]]) {
      expect(() => active(withDefault(bad)), JSON.stringify(bad)).toThrow(/defaultModel/);
    }
  });

  test("i1065: the control-api function gets HAMH_DEFAULT_MODEL and the control stack prints DefaultModel", async () => {
    const json = await controlUnder(withDefault(OPUS));
    expect(controlApiEnv(json).HAMH_DEFAULT_MODEL).toBe(OPUS);
    expect(json.Outputs?.DefaultModel?.Value).toBe(OPUS);
  });

  test("i1065: without the setting the function has no such variable and the stack no such output", async () => {
    const json = await controlUnder(THREE_ACCOUNTS);
    expect(controlApiEnv(json)).not.toHaveProperty("HAMH_DEFAULT_MODEL");
    expect(json.Outputs ?? {}).not.toHaveProperty("DefaultModel");
  });
});
