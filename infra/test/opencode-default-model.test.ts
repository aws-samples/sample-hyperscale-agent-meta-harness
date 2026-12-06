// The stage's own default model for OpenCode. The optional `opencodeDefaultModel` of the account-file entry names the `id` of a selectable
// model of OpenCode in engine/catalog/models.json. The CDK app hands it to the control-api Lambda as `HAMH_OPENCODE_DEFAULT_MODEL`, which marks that OpenCode row
// `default` in `GET /v1/direct/models`, and the control stack prints it as the output `OpenCodeDefaultModel` so that an update of the stage keeps it. Without it
// nothing changes: no variable and no output. The default model of the default engine (`defaultModel`) is its own setting.
import { describe, expect, test, vi } from "vitest";
import * as config from "../lib/config.ts";
import { THREE_ACCOUNTS, withEnv, writeAccountsFile } from "./accounts-three.ts";

const SOL = "us.openai.gpt-6.1-sol";
const GLM = "us.zai.glm-5.3"; // a selectable model of the default engine that OpenCode's list does not carry
const withFields = (fields: Record<string, unknown>) => ({
  ...THREE_ACCOUNTS,
  accounts: THREE_ACCOUNTS.accounts.map((a: any) => (a.role === "active" ? { ...a, ...fields } : a)),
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

describe("the stage's default model for OpenCode", () => {
  test("b1062: every selectable model of OpenCode may be the stage's OpenCode default, and the entry keeps it", () => {
    const ids = config.selectableOpencodeDefaultModels();
    expect(ids).toContain(SOL);
    expect(ids).not.toContain(GLM);
    for (const id of ids) expect(active(withFields({ opencodeDefaultModel: id })).opencodeDefaultModel).toBe(id);
    expect(active(THREE_ACCOUNTS).opencodeDefaultModel).toBeUndefined();
  });

  test("b1062: a value that is no selectable OpenCode id is refused with the field's name", () => {
    for (const bad of ["no-such-model", "sol-6.1", GLM, "", 5, null, [SOL]]) {
      expect(() => active(withFields({ opencodeDefaultModel: bad })), JSON.stringify(bad)).toThrow(/opencodeDefaultModel/);
    }
  });

  test("b1062: the control-api function gets HAMH_OPENCODE_DEFAULT_MODEL and the control stack prints OpenCodeDefaultModel", async () => {
    const json = await controlUnder(withFields({ opencodeDefaultModel: SOL }));
    expect(controlApiEnv(json).HAMH_OPENCODE_DEFAULT_MODEL).toBe(SOL);
    expect(json.Outputs?.OpenCodeDefaultModel?.Value).toBe(SOL);
    // The default model of the default engine is another setting: none is set here.
    expect(controlApiEnv(json)).not.toHaveProperty("HAMH_DEFAULT_MODEL");
    expect(json.Outputs ?? {}).not.toHaveProperty("DefaultModel");
  });

  test("b1062: the two default models go in together", async () => {
    const json = await controlUnder(withFields({ defaultModel: GLM, opencodeDefaultModel: SOL }));
    expect(controlApiEnv(json).HAMH_DEFAULT_MODEL).toBe(GLM);
    expect(controlApiEnv(json).HAMH_OPENCODE_DEFAULT_MODEL).toBe(SOL);
  });

  test("b1062: without the setting the function has no such variable and the stack no such output", async () => {
    const json = await controlUnder(THREE_ACCOUNTS);
    expect(controlApiEnv(json)).not.toHaveProperty("HAMH_OPENCODE_DEFAULT_MODEL");
    expect(json.Outputs ?? {}).not.toHaveProperty("OpenCodeDefaultModel");
  });
});
