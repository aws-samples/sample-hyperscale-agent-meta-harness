// Issue 1421: aws-cdk-lib's CfnRuntime has no PlatformVersion property, and AgentCore creates a runtime without a platform version on V2 (the default of runtimes
// created since 2026-11-12). The Instances runtime has no custom resource that sets the platform afterwards, so the template pins it to V1 with the CloudFormation
// property PlatformVersion, whatever platform the stage chooses, until V2 on Instances is proved. The microVM runtime stays as it was: created on AgentCore's default
// and set to the stage's platform by its custom resource. A stage without the Instances part keeps its template.
import { existsSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, test, vi } from "vitest";
import { withCdkJsonContext } from "./helpers.ts";
import { THREE_ACCOUNTS as DOC, withEnv, writeAccountsFile } from "./accounts-three.ts";

const ENTRY = DOC.accounts[1];
const fileWith = (extra: Record<string, unknown>) => writeAccountsFile({ ...DOC, accounts: [DOC.accounts[0], { ...ENTRY, ...extra }, DOC.accounts[2]] });
const BASE = writeAccountsFile(DOC);

/** The runtimes template for the active entry of `file`, the setting HAMH_RUNTIME_PLATFORM `setting`, with the Instances part when `instances`. */
function runtimesTemplate(file: string, setting: string | undefined, instances: boolean): Promise<any> {
  return synthStage(file, setting, instances).then((s) => s.template);
}

/**
 * The runtimes template and the report of the synth's template check (the CDK's CloudFormation Validate, on through cdk.json) of the app built for `file`, `setting` and
 * `instances`. The App writes the report into a temp folder of its own (`app.outdir`), which this removes.
 */
function synthStage(file: string, setting: string | undefined, instances: boolean): Promise<{ template: any; report: any }> {
  // CDK_VALIDATION=false would switch the template check off and leave no report; these tests build the app as a deploy does, with the check on.
  return withEnv({ HAMH_ACCOUNTS_FILE: file, HAMH_AWS_PROFILE: undefined, HAMH_COMPUTE_INSTANCES: undefined, HAMH_RUNTIME_PLATFORM: setting, HAMH_NO_DEPRECATION_NOTICES: "1",
    CDK_VALIDATION: undefined }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const { Template } = await import("aws-cdk-lib/assertions");
    const image = (repo: string) => `${ENTRY.account}.dkr.ecr.${ENTRY.region}.amazonaws.com/hamh-direct-${repo}@sha256:${"a".repeat(64)}`;
    const app = withCdkJsonContext(() => buildApp({ stage: "direct", workerImage: image("worker-python"), deliveryImage: image("delivery"),
      ...(instances ? { computeInstances: "on" } : {}) }));
    try {
      const runtimes = (app.node.children as any[]).find((c) => c.stackName === "hamh-direct-runtimes");
      const template = Template.fromStack(runtimes).toJSON();
      const report = JSON.parse(readFileSync(join(app.outdir, "validation-report.json"), "utf8"));
      return { template, report };
    } finally {
      if (existsSync(app.outdir)) rmSync(app.outdir, { recursive: true, force: true });
    }
  });
}

/** Every finding the template check excused (acknowledged), as rule, construct path and property paths. */
const excused = (report: any): string[] =>
  (report.pluginReports ?? []).flatMap((p: any) => (p.suppressedViolations ?? []).flatMap((v: any) =>
    (v.violatingConstructs ?? []).map((c: any) => `${p.pluginName} ${v.ruleName} ${c.constructPath} ${(c.cloudFormationResource?.propertyPaths ?? []).join(",")}`)));

/** The runtimes of a template by construct id. */
const runtimesOf = (t: any): Record<string, any> =>
  Object.fromEntries(Object.entries(t.Resources).filter(([, r]: any) => r.Type === "AWS::BedrockAgentCore::Runtime")) as Record<string, any>;

/** The platform of the create and the update call of the one custom resource, which must exist. */
const callPlatforms = (t: any): string[] => {
  const crs = Object.values(t.Resources).filter((r: any) => r.Type === "Custom::AWS") as any[];
  expect(crs).toHaveLength(1);
  expect(JSON.stringify(crs[0].Properties.Create)).toContain("WorkerPython\"");
  expect(JSON.stringify(crs[0].Properties.Create)).not.toContain("WorkerPythonInstances");
  return [crs[0].Properties.Create, crs[0].Properties.Update].map((c) => /\\"platformVersion\\":\\"(V[12])\\"/.exec(JSON.stringify(c))?.[1] ?? "none");
};

/** The stages of the tests: no platform set, the entry's runtimePlatform V2, and the setting HAMH_RUNTIME_PLATFORM=V2, with the platform each one chooses. */
const STAGES: [string, () => string, string | undefined, string][] = [
  ["no platform set", () => BASE, undefined, "V1"],
  ["entry runtimePlatform V2", () => fileWith({ runtimePlatform: "V2" }), undefined, "V2"],
  ["HAMH_RUNTIME_PLATFORM=V2", () => BASE, "V2", "V2"],
];

describe("issue 1421: the Instances runtime is created on platform V1", () => {
  test("i1421_the Instances runtime carries PlatformVersion V1 with no platform set, with an entry runtimePlatform V2 and with HAMH_RUNTIME_PLATFORM=V2", async () => {
    for (const [what, file, setting] of STAGES) {
      const rts = runtimesOf(await runtimesTemplate(file(), setting, true));
      expect(Object.keys(rts).sort(), what).toEqual(["WorkerPython", "WorkerPythonInstances"]);
      expect(rts.WorkerPythonInstances.Properties.PlatformVersion, what).toBe("V1");
    }
  });

  test("i1421_with the Instances part only that runtime carries PlatformVersion; the microVM runtime's custom resource still sends the stage's platform", async () => {
    for (const [what, file, setting, platform] of STAGES) {
      const t = await runtimesTemplate(file(), setting, true);
      const rts = runtimesOf(t);
      expect(rts.WorkerPython.Properties, what).not.toHaveProperty("PlatformVersion");
      expect(Object.entries(rts).filter(([, r]) => "PlatformVersion" in r.Properties).map(([id]) => id), what).toEqual(["WorkerPythonInstances"]);
      expect(callPlatforms(t), what).toEqual([platform, platform]);
    }
  });

  test("i1421_without the Instances part the runtimes template holds one runtime with no PlatformVersion and the same custom resource", async () => {
    for (const [what, file, setting, platform] of STAGES) {
      const t = await runtimesTemplate(file(), setting, false);
      const rts = runtimesOf(t);
      expect(Object.keys(rts), what).toEqual(["WorkerPython"]);
      expect(rts.WorkerPython.Properties, what).not.toHaveProperty("PlatformVersion");
      expect(JSON.stringify(t), what).not.toContain("PlatformVersion");
      expect(callPlatforms(t), what).toEqual([platform, platform]);
    }
  });

  test("i1421_the synth's template check excuses one finding, PlatformVersion on the Instances runtime, and none without the Instances part", async () => {
    // The check's bundled schema of AWS::BedrockAgentCore::Runtime predates PlatformVersion (rule F3002, additional property), which the CloudFormation reference lists.
    // The CDK matches an acknowledgement by rule id across the app, so this pins what it excuses: that one property on that one runtime.
    const on = await synthStage(BASE, undefined, true);
    expect(excused(on.report)).toEqual(["CloudFormation Validate F3002 hamh-direct-runtimes/WorkerPythonInstances Properties.PlatformVersion"]);
    const off = await synthStage(BASE, undefined, false);
    expect(excused(off.report)).toEqual([]);
  });

  test("i1421_the tests build the app with the template check on, also when the caller's environment switches it off", async () => {
    const before = process.env.CDK_VALIDATION;
    process.env.CDK_VALIDATION = "false";
    try {
      const { report } = await synthStage(BASE, undefined, true);
      expect(excused(report)).toHaveLength(1);
    } finally {
      if (before === undefined) delete process.env.CDK_VALIDATION;
      else process.env.CDK_VALIDATION = before;
    }
  });

  test("i1421_the Instances runtime holds the properties it held before and PlatformVersion, nothing else", async () => {
    const rts = runtimesOf(await runtimesTemplate(BASE, undefined, true));
    expect(Object.keys(rts.WorkerPythonInstances.Properties).sort()).toEqual([
      "AgentRuntimeArtifact", "AgentRuntimeName", "CapacityProviderConfiguration", "EnvironmentVariables", "FilesystemConfigurations", "LifecycleConfiguration",
      "PlatformVersion", "ProtocolConfiguration", "RoleArn", "Tags",
    ]);
  });
});
