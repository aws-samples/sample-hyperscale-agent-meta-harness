// Issue 1317: the stage setting HAMH_RUNTIME_PLATFORM chooses the platform version of the microVM worker runtime for a stage that setup manages. lib/config.ts
// `resolveRuntimePlatform` takes the setting when it is set (V1 or V2 in any letter case, trimmed), else the entry's `runtimePlatform` (the committed accounts.json
// route keeps working), else V1; any other word stops the synth and names the setting. `RUNTIME_PLATFORM` is that answer for the process environment.
import { describe, expect, test, vi } from "vitest";
import { withCdkJsonContext } from "./helpers.ts";
import { THREE_ACCOUNTS as DOC, withEnv, writeAccountsFile } from "./accounts-three.ts";

const ENTRY = DOC.accounts[1];
const fileWith = (extra: Record<string, unknown>) => writeAccountsFile({ ...DOC, accounts: [DOC.accounts[0], { ...ENTRY, ...extra }, DOC.accounts[2]] });

/** The platform of the update call of the microVM runtime's custom resource, for the active entry of `file` and the setting `setting`. */
function platformOf(file: string, setting: string | undefined): Promise<string[]> {
  return withEnv({ HAMH_ACCOUNTS_FILE: file, HAMH_AWS_PROFILE: undefined, HAMH_COMPUTE_INSTANCES: undefined, HAMH_RUNTIME_PLATFORM: setting, HAMH_NO_DEPRECATION_NOTICES: "1" }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const { Template } = await import("aws-cdk-lib/assertions");
    const image = (repo: string) => `${ENTRY.account}.dkr.ecr.${ENTRY.region}.amazonaws.com/hamh-direct-${repo}@sha256:${"a".repeat(64)}`;
    const app = withCdkJsonContext(() => buildApp({ stage: "direct", workerImage: image("worker-python"), deliveryImage: image("delivery") }));
    const runtimes = (app.node.children as any[]).find((c) => c.stackName === "hamh-direct-runtimes");
    const crs = Object.values(Template.fromStack(runtimes).toJSON().Resources).filter((r: any) => r.Type === "Custom::AWS") as any[];
    expect(crs).toHaveLength(1);
    return [crs[0].Properties.Create, crs[0].Properties.Update].map((c) => /\\"platformVersion\\":\\"(V[12])\\"/.exec(JSON.stringify(c))?.[1] ?? "none");
  });
}

describe("issue 1317: HAMH_RUNTIME_PLATFORM, the stage setting of the runtime platform", () => {
  test("i1317_the setting comes first, then the entry's runtimePlatform, then V1", async () => {
    const { resolveRuntimePlatform } = await import("../lib/config.ts");
    expect(resolveRuntimePlatform(undefined, undefined)).toBe("V1");
    expect(resolveRuntimePlatform("", undefined)).toBe("V1");
    expect(resolveRuntimePlatform(" \t", "V2")).toBe("V2");
    expect(resolveRuntimePlatform(undefined, "V2")).toBe("V2");
    expect(resolveRuntimePlatform("V2", undefined)).toBe("V2");
    expect(resolveRuntimePlatform(" v2 ", "V1")).toBe("V2");
    expect(resolveRuntimePlatform("V1", "V2")).toBe("V1");
  });

  test("i1317_a word other than V1 or V2 stops the synth and names the setting", async () => {
    const { resolveRuntimePlatform } = await import("../lib/config.ts");
    for (const bad of ["V3", "2", "on", "default", "V1,V2"]) {
      expect(() => resolveRuntimePlatform(bad, undefined), bad).toThrow(/HAMH_RUNTIME_PLATFORM=".*" is not a runtime platform: V1 or V2/);
    }
  });

  test("i1317_the setting reaches the update call of the custom resource, over the entry", async () => {
    expect(await platformOf(writeAccountsFile(DOC), "V2")).toEqual(["V2", "V2"]);
    expect(await platformOf(writeAccountsFile(DOC), "v2")).toEqual(["V2", "V2"]);
    expect(await platformOf(fileWith({ runtimePlatform: "V2" }), "V1")).toEqual(["V1", "V1"]);
    expect(await platformOf(fileWith({ runtimePlatform: "V2" }), undefined)).toEqual(["V2", "V2"]);
    expect(await platformOf(writeAccountsFile(DOC), undefined)).toEqual(["V1", "V1"]);
  });
});
