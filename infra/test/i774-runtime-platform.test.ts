// Issue 774: the platform version of the worker runtimes is a stage setting, the optional `runtimePlatform` of the accounts.json entry (lib/config.ts
// `parseRuntimePlatform`; scripts/lib/aws_target.py holds the same rule). The microVM runtime's custom resource sends it in UpdateAgentRuntime: V2 when the entry asks
// for it, V1 otherwise. An entry without the field, or with `V1`, synthesizes every stack byte for byte as the committed accounts file does, so a stage goes back to V1
// by removing the field (or writing V1) and deploying. The Instances runtime has no custom resource; issue 1421 pins it to V1 in the template (PlatformVersion), whatever the stage chooses.
import { describe, expect, test, vi } from "vitest";
import { withCdkJsonContext } from "./helpers.ts";
import { THREE_ACCOUNTS as DOC, withEnv, writeAccountsFile } from "./accounts-three.ts";

const ENTRY = DOC.accounts[1];
const fileWith = (extra: Record<string, unknown>) => writeAccountsFile({ ...DOC, accounts: [DOC.accounts[0], { ...ENTRY, ...extra }, DOC.accounts[2]] });

/** Every template of the app built with images for the active entry of `file` (with the Instances part when `instances`), by stack name. */
function templates(file: string, instances = false): Promise<Record<string, any>> {
  return withEnv({ HAMH_ACCOUNTS_FILE: file, HAMH_AWS_PROFILE: undefined, HAMH_COMPUTE_INSTANCES: undefined, HAMH_NO_DEPRECATION_NOTICES: "1" }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const { Template } = await import("aws-cdk-lib/assertions");
    const image = (repo: string) => `${ENTRY.account}.dkr.ecr.${ENTRY.region}.amazonaws.com/hamh-direct-${repo}@sha256:${"a".repeat(64)}`;
    const app = withCdkJsonContext(() => buildApp({ stage: "direct", workerImage: image("worker-python"), deliveryImage: image("delivery"),
      ...(instances ? { computeInstances: "on" } : {}) }));
    const out: Record<string, any> = {};
    for (const s of app.node.children.filter((c) => "templateOptions" in c) as any[]) out[s.stackName] = Template.fromStack(s).toJSON();
    return out;
  });
}

/** The create and update calls of the microVM runtime's custom resource, as the template holds them. */
const calls = (t: Record<string, any>) => {
  const crs = Object.values(t["hamh-direct-runtimes"].Resources).filter((r: any) => r.Type === "Custom::AWS") as any[];
  expect(crs).toHaveLength(1);
  return [JSON.stringify(crs[0].Properties.Create), JSON.stringify(crs[0].Properties.Update)];
};

const BASE = writeAccountsFile(DOC);

describe("issue 774: the platform version of the worker runtimes follows the stage's runtimePlatform", () => {
  test("i774_a V2 entry gives the update call platform V2, in its create and its update", async () => {
    for (const call of calls(await templates(fileWith({ runtimePlatform: "V2" })))) {
      expect(call).toContain('\\"platformVersion\\":\\"V2\\"');
      expect(call).not.toContain('\\"platformVersion\\":\\"V1\\"');
      // The rest of the call stays the whole configuration: UpdateAgentRuntime replaces all of it.
      for (const needle of ["updateAgentRuntime", '\\"requireMMDSV2\\":true', '\\"networkMode\\":\\"VPC\\"', "/mnt/workspace"]) expect(call).toContain(needle);
    }
  });

  test("i774_no field or V1 gives platform V1, byte for byte the templates of the entry before the setting existed", async () => {
    const before = await templates(BASE);
    for (const call of calls(before)) expect(call).toContain('\\"platformVersion\\":\\"V1\\"');
    const v1 = await templates(fileWith({ runtimePlatform: "V1" }));
    expect(JSON.stringify(v1)).toBe(JSON.stringify(before));
    // Rollback: an entry that ran V2 and goes back to V1 (or drops the field) synthesizes the V1 templates again.
    const v2 = await templates(fileWith({ runtimePlatform: "V2" }));
    expect(JSON.stringify(v2)).not.toBe(JSON.stringify(before));
    for (const [name, t] of Object.entries(before)) if (name !== "hamh-direct-runtimes") expect(v2[name], name).toEqual(t);
  });

  test("i774_the Instances runtime has no custom resource and carries PlatformVersion V1 (issue 1421), the microVM runtime none, on a V2 stage", async () => {
    const t = (await templates(fileWith({ runtimePlatform: "V2" }), true))["hamh-direct-runtimes"];
    const runtimes = Object.entries(t.Resources).filter(([, r]: any) => r.Type === "AWS::BedrockAgentCore::Runtime");
    expect(runtimes.map(([id]) => id).sort()).toEqual(["WorkerPython", "WorkerPythonInstances"]);
    const props = Object.fromEntries(runtimes.map(([id, r]: any) => [id, r.Properties]));
    expect(props.WorkerPython).not.toHaveProperty("PlatformVersion");
    expect(props.WorkerPythonInstances.PlatformVersion).toBe("V1");
    const crs = Object.values(t.Resources).filter((r: any) => r.Type === "Custom::AWS") as any[];
    expect(crs).toHaveLength(1);
    expect(JSON.stringify(crs[0].Properties.Create)).toContain("WorkerPython\"");
    expect(JSON.stringify(crs[0].Properties.Create)).not.toContain("WorkerPythonInstances");
  });

  test("i774_any other value stops the synth and names the field and the two values", async () => {
    for (const bad of ["v2", "V3", "", 2, null]) {
      await expect(templates(fileWith({ runtimePlatform: bad }))).rejects.toThrow(/accounts\.json accounts\[1\]: runtimePlatform must be V1 or V2/);
    }
  });
});
